//! The Linux machine, through Hyper-V's own interface (WMI, `root\virtualization\v2`): no PowerShell. Actions are
//! begun and then asked after, so that a game is seen while one runs.

use std::mem::ManuallyDrop;
use std::path::PathBuf;

use shared::Vm;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket,
    EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayCreateVector, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayPutElement,
};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_ARRAY, VT_BSTR};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemObjectTextSrc, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WMI_OBJ_TEXT_WMI_DTD_2_0, WbemLocator,
};
use windows::core::{BSTR, GUID, HRESULT, HSTRING, w};

use super::host::MachineDisk;
use crate::keeper::{Act, Machine, Progress};

/// How long Hyper-V may take to answer a question.
const PATIENCE_MS: i32 = 10_000;
/// `WbemObjectTextSrc`, which writes an object as `ModifyResourceSettings` wants it.
const TEXT_SOURCE: GUID = GUID::from_u128(0x8d1c559d_84f0_4bb3_a7d5_56a7435a9ba6);
/// What `RequestStateChange` takes: run, save, pause.
const RUN: i32 = 2;
const SAVE: i32 = 6;
const PAUSE: i32 = 9;

enum Waiting {
    Nothing,
    Job(String),
    /// Linux was asked to shut down: done when the machine is off.
    Off,
    Failed(String),
}

struct Found {
    /// Hyper-V's own name for the machine.
    id: String,
    path: String,
}

pub struct HyperV {
    name: String,
    services: Option<IWbemServices>,
    found: Option<Found>,
    waiting: Waiting,
    disk: MachineDisk,
}

/// COM for the thread the machine is asked from, once.
pub fn start_com() {
    // SAFETY: called once, first thing on the keeper's thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = CoInitializeSecurity(
            None,
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
            None,
        );
    }
}

fn said(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {} ({:#x})", e.message(), e.code().0)
}

impl HyperV {
    pub fn new(name: String, disk: MachineDisk) -> Self {
        HyperV { name, services: None, found: None, waiting: Waiting::Nothing, disk }
    }

    fn services(&mut self) -> Result<IWbemServices, String> {
        if let Some(services) = &self.services {
            return Ok(services.clone());
        }
        // SAFETY: plain COM calls with values that live across them.
        let services = unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| said("Windows' management is not there", e))?;
            let services = locator
                .ConnectServer(
                    &BSTR::from(r"ROOT\virtualization\v2"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .map_err(|e| said("Hyper-V does not answer", e))?;
            // 10, 0: Windows' own authentication, nobody stood in for.
            CoSetProxyBlanket(&services, 10, 0, None, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)
                .map_err(|e| said("Hyper-V refuses", e))?;
            services
        };
        self.services = Some(services.clone());
        Ok(services)
    }

    fn query(&mut self, wql: &str) -> Result<Vec<IWbemClassObject>, String> {
        let services = self.services()?;
        let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        let fail = |e| said("Hyper-V does not answer", e);
        // SAFETY: the enumerator and what it yields are owned here.
        let result = unsafe {
            let found = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None).map_err(fail);
            found.and_then(|found| {
                let mut all = Vec::new();
                loop {
                    let mut next = [None];
                    let mut returned = 0;
                    let hr: HRESULT = found.Next(PATIENCE_MS, &mut next, &mut returned);
                    hr.ok().map_err(fail)?;
                    match next[0].take() {
                        Some(object) if returned == 1 => all.push(object),
                        // 1: no more. 0x40004: not within the patience.
                        _ if hr.0 == 0x0004_0004 => return Err("Hyper-V takes too long to answer".to_string()),
                        _ => return Ok(all),
                    }
                }
            })
        };
        // After a failure the connection is made anew: the service behind it may have started again.
        if result.is_err() {
            self.services = None;
        }
        result
    }

    fn one(&mut self, wql: &str, what: &str) -> Result<IWbemClassObject, String> {
        self.query(wql)?.into_iter().next().ok_or_else(|| format!("Hyper-V knows no {what}"))
    }

    fn object(&mut self, path: &str) -> Result<IWbemClassObject, String> {
        let services = self.services()?;
        let mut object = None;
        // SAFETY: the answer is owned by `object`.
        unsafe { services.GetObject(&BSTR::from(path), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut object), None) }
            .map_err(|e| said("Hyper-V does not answer", e))?;
        object.ok_or_else(|| "Hyper-V does not answer".into())
    }

    /// The machine by its name, asked anew each time: its state comes with it.
    fn machine(&mut self) -> Result<(IWbemClassObject, String), String> {
        let name = self.name.replace('\\', "\\\\").replace('\'', "\\'");
        let machine = self.one(
            &format!("SELECT * FROM Msvm_ComputerSystem WHERE ElementName='{name}'"),
            &format!("machine called {}", self.name),
        )?;
        let id = string(&machine, "Name")?;
        if self.found.as_ref().is_none_or(|f| f.id != id) {
            let path = string(&machine, "__PATH")?;
            self.found = Some(Found { id: id.clone(), path });
            self.find_disk(&id);
        }
        Ok((machine, id))
    }

    fn found(&mut self) -> Result<(String, String), String> {
        if self.found.is_none() {
            self.machine()?;
        }
        let found = self.found.as_ref().ok_or("Hyper-V knows no such machine")?;
        Ok((found.id.clone(), found.path.clone()))
    }

    /// The drive with the machine's work disk, for how much room is left there.
    fn find_disk(&mut self, id: &str) {
        let Ok(disks) = self.query(&format!(
            "SELECT * FROM Msvm_StorageAllocationSettingData WHERE InstanceID LIKE 'Microsoft:{id}%' AND ResourceType=31"
        )) else {
            return;
        };
        let files: Vec<String> = disks.iter().flat_map(|d| strings(d, "HostResource")).collect();
        let file = files.iter().find(|f| f.to_ascii_lowercase().ends_with("work.vhdx")).or_else(|| files.first());
        if let Ok(mut disk) = self.disk.lock() {
            *disk = file.map(PathBuf::from);
        }
    }

    fn setting(&mut self, class: &str) -> Result<IWbemClassObject, String> {
        let (id, _) = self.found()?;
        self.one(&format!("SELECT * FROM {class} WHERE InstanceID LIKE 'Microsoft:{id}%'"), "settings of the machine")
    }

    /// Calls a method and returns the job it started, if it did not finish at once.
    fn call(&mut self, path: &str, class: &str, method: &str, given: Vec<(&str, VARIANT)>) -> Result<Option<String>, String> {
        let class = self.object(class)?;
        let services = self.services()?;
        let fail = |e| said(method, e);
        // SAFETY: the objects are owned here; the names are turned into what Windows reads for the length of each call.
        let answer = unsafe {
            let mut signature = None;
            class.GetMethod(&HSTRING::from(method), 0, &mut signature, std::ptr::null_mut()).map_err(fail)?;
            let parameters = match signature {
                Some(signature) => {
                    let parameters = signature.SpawnInstance(0).map_err(fail)?;
                    for (name, value) in &given {
                        parameters.Put(&HSTRING::from(*name), 0, value, 0).map_err(fail)?;
                    }
                    Some(parameters)
                }
                None => None,
            };
            let mut answer = None;
            services
                .ExecMethod(
                    &BSTR::from(path),
                    &BSTR::from(method),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    parameters.as_ref(),
                    Some(&mut answer),
                    None,
                )
                .map_err(fail)?;
            answer.ok_or_else(|| format!("{method}: no answer"))?
        };
        match number(&answer, "ReturnValue")? {
            0 => Ok(None),
            4096 => Ok(Some(string(&answer, "Job")?)),
            other => Err(format!("{method}: Hyper-V refused ({other})")),
        }
    }

    fn change(&mut self, state: i32) -> Result<Option<String>, String> {
        self.machine()?;
        let (_, path) = self.found()?;
        self.call(&path, "Msvm_ComputerSystem", "RequestStateChange", vec![("RequestedState", VARIANT::from(state))])
    }

    fn shut_down(&mut self) -> Result<(), String> {
        let (id, _) = self.found()?;
        let component =
            self.one(&format!("SELECT * FROM Msvm_ShutdownComponent WHERE SystemName='{id}'"), "way to ask Linux to shut down")?;
        let path = string(&component, "__PATH")?;
        let given = vec![("Force", VARIANT::from(true)), ("Reason", VARIANT::from("Cody Worker"))];
        self.call(&path, "Msvm_ShutdownComponent", "InitiateShutdown", given).map(drop)
    }

    fn modify(&mut self, settings: &IWbemClassObject) -> Result<(), String> {
        let fail = |e| said("the settings cannot be written", e);
        // SAFETY: the text source is used while it lives.
        let text = unsafe {
            let source: IWbemObjectTextSrc = CoCreateInstance(&TEXT_SOURCE, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
            source.GetText(0, settings, WMI_OBJ_TEXT_WMI_DTD_2_0.0 as u32, None).map_err(fail)?
        };
        let service = self.one("SELECT * FROM Msvm_VirtualSystemManagementService", "management service")?;
        let path = string(&service, "__PATH")?;
        // A job of this takes a moment; its end is not waited for, the next look asks for the limit again.
        self.call(
            &path,
            "Msvm_VirtualSystemManagementService",
            "ModifyResourceSettings",
            vec![("ResourceSettings", list(&[text]).map_err(fail)?)],
        )
        .map(drop)
    }
}

fn value(object: &IWbemClassObject, name: &str) -> Result<VARIANT, String> {
    let mut value = VARIANT::default();
    // SAFETY: the value is written by the call and dropped by its owner.
    unsafe { object.Get(&HSTRING::from(name), 0, &mut value, None, None) }.map_err(|e| said(name, e))?;
    Ok(value)
}

fn string(object: &IWbemClassObject, name: &str) -> Result<String, String> {
    BSTR::try_from(&value(object, name)?).map(|s| s.to_string()).map_err(|e| said(name, e))
}

/// Windows hands small numbers over as numbers and large ones as text.
fn number(object: &IWbemClassObject, name: &str) -> Result<u64, String> {
    let value = value(object, name)?;
    if let Ok(number) = i32::try_from(&value) {
        return Ok(number as u32 as u64);
    }
    BSTR::try_from(&value).ok().and_then(|s| s.to_string().parse().ok()).ok_or_else(|| format!("{name} is no number"))
}

fn strings(object: &IWbemClassObject, name: &str) -> Vec<String> {
    let Ok(value) = value(object, name) else { return Vec::new() };
    let mut all = Vec::new();
    // SAFETY: the kind is checked before the array is read within its bounds.
    unsafe {
        let inner = &value.Anonymous.Anonymous;
        if inner.vt != VARENUM(VT_ARRAY.0 | VT_BSTR.0) {
            return all;
        }
        let array: *const SAFEARRAY = inner.Anonymous.parray;
        let (Ok(from), Ok(to)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) else { return all };
        for index in from..=to {
            let mut element = BSTR::new();
            if SafeArrayGetElement(array, &index, (&raw mut element).cast()).is_ok() {
                all.push(element.to_string());
            }
        }
    }
    all
}

/// A list of texts as Windows takes it.
fn list(texts: &[BSTR]) -> windows::core::Result<VARIANT> {
    // SAFETY: the array is as long as the list; the value owns it from here on.
    unsafe {
        let array = SafeArrayCreateVector(VT_BSTR, 0, texts.len() as u32);
        if array.is_null() {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY));
        }
        let mut value = VARIANT::default();
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = VARENUM(VT_ARRAY.0 | VT_BSTR.0);
        inner.Anonymous = std::mem::zeroed();
        inner.Anonymous.parray = array;
        for (index, text) in texts.iter().enumerate() {
            // The array keeps a copy.
            let text = ManuallyDrop::new(text.clone());
            let put = SafeArrayPutElement(array, &(index as i32), text.as_ptr().cast());
            drop(ManuallyDrop::into_inner(text));
            put?;
        }
        Ok(value)
    }
}

/// Hyper-V's numbers for a machine's state.
fn state(number: u64) -> Result<Vm, String> {
    Ok(match number {
        // Running; a checkpoint being taken; Linux shutting down.
        2 | 4 | 32771 | 32774 => Vm::Running,
        3 => Vm::Off,
        9 | 32768 | 32776 => Vm::Paused,
        6 | 32769 => Vm::Saved,
        10 | 32770 | 32777 => Vm::Starting,
        32773 | 32779 => Vm::Saving,
        other => return Err(format!("Hyper-V says the machine's state is {other}")),
    })
}

impl Machine for HyperV {
    fn state(&mut self) -> Result<Vm, String> {
        let (machine, _) = self.machine()?;
        state(number(&machine, "EnabledState")?)
    }

    fn begin(&mut self, act: Act) -> Result<(), String> {
        self.waiting = match act {
            Act::ShutDown => {
                self.shut_down()?;
                Waiting::Off
            }
            _ => {
                let wanted = match act {
                    Act::Start | Act::Resume => RUN,
                    Act::Pause => PAUSE,
                    _ => SAVE,
                };
                self.change(wanted)?.map_or(Waiting::Nothing, Waiting::Job)
            }
        };
        Ok(())
    }

    fn progress(&mut self) -> Progress {
        let result = match &self.waiting {
            Waiting::Nothing => Ok(()),
            Waiting::Failed(why) => Err(why.clone()),
            Waiting::Off => match self.state() {
                Ok(Vm::Off) => Ok(()),
                _ => return Progress::Busy,
            },
            Waiting::Job(path) => {
                let path = path.clone();
                let Ok(job) = self.object(&path) else { return Progress::Busy };
                match number(&job, "JobState") {
                    // Completed, also with warnings.
                    Ok(7 | 32768) => Ok(()),
                    Ok(8..=10) => Err(string(&job, "ErrorDescription")
                        .ok()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Hyper-V gave no reason".into())),
                    _ => return Progress::Busy,
                }
            }
        };
        self.waiting = match &result {
            Ok(()) => Waiting::Nothing,
            Err(why) => Waiting::Failed(why.clone()),
        };
        Progress::Done(result)
    }

    fn limit(&mut self) -> Result<u8, String> {
        let settings = self.setting("Msvm_ProcessorSettingData")?;
        Ok((number(&settings, "Limit")? / 1000).min(100) as u8)
    }

    fn set_limit(&mut self, percent: u8) -> Result<(), String> {
        let settings = self.setting("Msvm_ProcessorSettingData")?;
        let limit = VARIANT::from(BSTR::from((u32::from(percent) * 1000).to_string()));
        // SAFETY: the object is this function's own copy.
        unsafe { settings.Put(w!("Limit"), 0, &limit, 0) }.map_err(|e| said("the processor limit", e))?;
        self.modify(&settings)
    }

    fn memory(&mut self) -> Result<u64, String> {
        let settings = self.setting("Msvm_MemorySettingData")?;
        Ok(number(&settings, "VirtualQuantity")? << 20)
    }

    fn load(&mut self) -> u8 {
        let Ok((id, _)) = self.found() else { return 0 };
        let processors = self.query(&format!("SELECT * FROM Msvm_Processor WHERE SystemName='{id}'")).unwrap_or_default();
        let all: u64 = processors.iter().filter_map(|p| number(p, "LoadPercentage").ok()).sum();
        (all / (processors.len() as u64).max(1)).min(100) as u8
    }
}
