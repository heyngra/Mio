use std::fs::{File, OpenOptions};
use std::path::Path;

use crate::gpt::SECTOR;
use crate::shrink::Target;

pub struct Candidate {
    pub id: String,
    pub model: String,
    pub sectors: u64,
    pub identity: String,
}

pub struct Stick {
    pub file: File,
    pub sectors: u64,
    pub id: Option<String>,
    pub label: String,
    pub identity: String,
    #[allow(dead_code)]
    locks: Vec<File>,
    #[cfg(target_os = "linux")]
    exclusive: bool,
}

pub use platform::{candidates, open, open_ro};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    FilesystemOnly,
    FilesystemAndTable,
}

impl Resize {
    pub fn table_resized(self) -> bool {
        self == Self::FilesystemAndTable
    }
}

impl Stick {
    pub fn lock_volumes(&mut self) -> Result<(), String> {
        platform::lock_volumes(self)
    }

    pub fn shrink(&mut self, target: &Target, new_last: u64) -> Result<Resize, String> {
        platform::shrink(self, target, new_last)
    }

    pub fn check_identity(&self, identity: &str, sectors: u64) -> Result<(), String> {
        if self.identity != identity || self.sectors != sectors {
            return Err("The selected stick changed. Select it again before flashing.".into());
        }
        Ok(())
    }

    pub fn eject(self) -> Result<(), String> {
        if self.id.is_none() {
            return Ok(());
        }
        platform::eject(self)
    }

    pub fn sync(&self) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|e| format!("cannot flush the stick: {e}"))
    }

    pub fn refresh_partitions(&self) -> Result<(), String> {
        if self.id.is_some() {
            return platform::refresh(self);
        }
        Ok(())
    }
}

pub fn open_file(path: &Path) -> Result<Stick, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let sectors = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        .len()
        / SECTOR;
    let identity =
        file_identity(&file).map_err(|e| format!("cannot identify {}: {e}", path.display()))?;
    Ok(Stick {
        file,
        sectors,
        id: None,
        label: path.display().to_string(),
        identity,
        locks: Vec::new(),
        #[cfg(target_os = "linux")]
        exclusive: false,
    })
}

#[cfg(unix)]
fn file_identity(file: &File) -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn file_identity(file: &File) -> std::io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(format!(
        "{}:{}:{}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::{null, null_mut, read_unaligned};
    use std::thread::sleep;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeUsb, CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW,
        FindNextVolumeW, FindVolumeClose, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DISK_GEOMETRY, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_DISK_GET_DRIVE_GEOMETRY,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_EJECT_MEDIA,
        IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_GET_DEVICE_NUMBER_EX,
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER_EX, STORAGE_PROPERTY_QUERY,
        StorageDeviceProperty,
    };

    use super::{Candidate, Resize, Stick, Target};
    use crate::gpt::{SECTOR, size};

    const MAX_DISKS: u32 = 32;
    const LOCK_ATTEMPTS: u32 = 20;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const NEEDS_ADMIN: &str = "disks can only be listed or written from an elevated terminal: open it with 'Run as administrator'";

    pub fn candidates() -> Result<Vec<Candidate>, String> {
        let system = system_disk().ok_or("cannot identify the Windows system disk")?;
        let mut sticks = Vec::new();
        for number in (0..MAX_DISKS).filter(|&number| number != system) {
            let Some(probe) = probe(number)? else {
                continue;
            };
            if probe.stick && probe.bytes > 0 {
                sticks.push(Candidate {
                    id: number.to_string(),
                    model: probe.model,
                    sectors: probe.bytes / SECTOR,
                    identity: probe.identity,
                });
            }
        }
        Ok(sticks)
    }

    pub fn open(id: &str) -> Result<Stick, String> {
        open_with(id, true)
    }

    pub fn open_ro(id: &str) -> Result<Stick, String> {
        open_with(id, false)
    }

    fn open_with(id: &str, write: bool) -> Result<Stick, String> {
        let number: u32 = id
            .parse()
            .map_err(|_| format!("'{id}' is not a disk number"))?;
        let probe = probe(number)?.ok_or_else(|| format!("there is no disk {number}"))?;
        if !probe.stick || system_disk().ok_or("cannot identify the Windows system disk")? == number
        {
            return Err(format!(
                "disk {number} ({}) is not a removable USB stick, so it is not written to",
                probe.model
            ));
        }
        let path = physical_path(number);
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .open(&path)
            .map_err(|e| {
                if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                    NEEDS_ADMIN.to_string()
                } else {
                    format!("cannot open {path}: {e}")
                }
            })?;
        let identity =
            identity(&file, number).map_err(|e| format!("Cannot identify disk {number}: {e}"))?;
        if probe.identity != identity {
            return Err(format!("Disk {number} changed while opening it."));
        }
        let geometry: DISK_GEOMETRY = query(&file, IOCTL_DISK_GET_DRIVE_GEOMETRY, &[])
            .map_err(|e| format!("cannot read the sector size of disk {number}: {e}"))?;
        if u64::from(geometry.BytesPerSector) != SECTOR {
            return Err(format!(
                "disk {number} has {}-byte sectors; only 512-byte sticks are supported",
                geometry.BytesPerSector
            ));
        }
        let sectors = length(&file)
            .map_err(|e| format!("cannot read the size of disk {number}: {e}"))?
            / SECTOR;
        if sectors != probe.bytes / SECTOR {
            return Err("The disk geometry changed while opening it.".into());
        }
        let label = format!("disk {number}: {} ({})", probe.model, size(sectors));
        Ok(Stick {
            file,
            sectors,
            id: Some(number.to_string()),
            label,
            identity,
            locks: Vec::new(),
        })
    }

    pub fn lock_volumes(stick: &mut Stick) -> Result<(), String> {
        let Some(number) = stick.id.as_deref().and_then(|id| id.parse::<u32>().ok()) else {
            return Ok(());
        };
        let current = probe(number)?.ok_or("Cannot identify the selected stick")?;
        stick.check_identity(&current.identity, current.bytes / SECTOR)?;
        for volume in volume_paths()? {
            let Ok(handle) = open_device(&volume, 0) else {
                continue;
            };
            if device_number(&handle).ok() != Some(number) {
                continue;
            }
            let locked = open_device(&volume, GENERIC_READ | GENERIC_WRITE)
                .map_err(|e| format!("cannot open volume {volume} for writing: {e}"))?;
            lock(&locked, &volume)?;
            stick.locks.push(locked);
        }
        Ok(())
    }

    pub fn shrink(stick: &mut Stick, target: &Target, new_last: u64) -> Result<Resize, String> {
        if target.fs != crate::shrink::Fs::Ntfs {
            return Err(format!(
                "Windows can only shrink NTFS partitions, not {}",
                target.name
            ));
        }
        let number = stick
            .id
            .as_deref()
            .and_then(|id| id.parse::<u32>().ok())
            .ok_or("only a real stick can be shrunk")?;
        let current = probe(number)?.ok_or("Cannot identify the selected stick")?;
        stick.check_identity(&current.identity, current.bytes / SECTOR)?;
        let offset = target.first * SECTOR;
        let old_size = (target.last - target.first + 1) * SECTOR;
        let bytes = (new_last - target.first + 1) * SECTOR;
        let guid = mio_util::gpt::guid_string(&target.guid);
        let script = format!(
            "$ErrorActionPreference = 'Stop'; \
            $p = Get-Partition -DiskNumber {number} | Where-Object {{ $_.Offset -eq {offset} -and $_.Size -eq {old_size} -and $_.Guid -and ([Guid]$_.Guid -eq [Guid]'{guid}') }}; \
            if (-not $p) {{ throw 'the approved partition was not found' }}; \
            $min = (Get-PartitionSupportedSize -InputObject $p).SizeMin; \
            if ($min -gt {bytes}) {{ throw ('the files on it need at least ' + [math]::Ceiling($min / 1MB) + ' MiB') }}; \
            Resize-Partition -InputObject $p -Size {bytes}"
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| format!("cannot run PowerShell: {e}"))?;
        if out.status.success() {
            Ok(Resize::FilesystemAndTable)
        } else {
            Err(format!(
                "Windows could not shrink {}: {}",
                target.name,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    pub fn eject(mut stick: Stick) -> Result<(), String> {
        stick.locks.clear();
        lock_volumes(&mut stick)?;
        control(&stick.file, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut [])
            .map(|_| ())
            .map_err(|e| format!("Windows did not eject the stick: {e}"))
    }

    pub fn refresh(stick: &Stick) -> Result<(), String> {
        control(&stick.file, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut [])
            .map(|_| ())
            .map_err(|e| format!("Windows did not reread the partition table: {e}"))
    }

    struct Probe {
        stick: bool,
        model: String,
        bytes: u64,
        identity: String,
    }

    fn probe(number: u32) -> Result<Option<Probe>, String> {
        let file = match open_device(&physical_path(number), 0) {
            Ok(file) => file,
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                return Err(NEEDS_ADMIN.into());
            }
            Err(_) => return Ok(None),
        };
        let Ok((usb, removable, model)) = storage_descriptor(&file) else {
            return Ok(None);
        };
        let Ok(identity) = identity(&file, number) else {
            return Ok(None);
        };
        Ok(Some(Probe {
            stick: usb && removable,
            model,
            bytes: length(&file).unwrap_or(0),
            identity,
        }))
    }

    fn system_disk() -> Option<u32> {
        let drive = std::env::var("SystemDrive").ok()?;
        let file = open_device(&format!(r"\\.\{drive}"), 0).ok()?;
        device_number(&file).ok()
    }

    fn physical_path(number: u32) -> String {
        format!(r"\\.\PhysicalDrive{number}")
    }

    fn lock(volume: &File, path: &str) -> Result<(), String> {
        let mut attempts = 0;
        while control(volume, FSCTL_LOCK_VOLUME, &[], &mut []).is_err() {
            attempts += 1;
            if attempts == LOCK_ATTEMPTS {
                return Err(format!(
                    "volume {path} is in use by another program; close Explorer windows and anything else using the stick"
                ));
            }
            sleep(Duration::from_millis(250));
        }
        control(volume, FSCTL_DISMOUNT_VOLUME, &[], &mut [])
            .map_err(|e| format!("cannot dismount {path}: {e}"))?;
        Ok(())
    }

    fn volume_paths() -> Result<Vec<String>, String> {
        let mut buf = [0u16; 64];
        let find = unsafe { FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32) };
        if find == INVALID_HANDLE_VALUE {
            return Err(format!(
                "cannot list the volumes: {}",
                io::Error::last_os_error()
            ));
        }
        let mut paths = vec![wide_text(&buf)];
        while unsafe { FindNextVolumeW(find, buf.as_mut_ptr(), buf.len() as u32) } != 0 {
            paths.push(wide_text(&buf));
        }
        unsafe { FindVolumeClose(find) };
        Ok(paths
            .into_iter()
            .map(|p| p.trim_end_matches('\\').to_string())
            .collect())
    }

    fn wide_text(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn open_device(path: &str, access: u32) -> io::Result<File> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    fn control(file: &File, code: u32, input: &[u8], out: &mut [u8]) -> io::Result<u32> {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                code,
                input.as_ptr().cast::<c_void>(),
                input.len() as u32,
                out.as_mut_ptr().cast::<c_void>(),
                out.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(returned)
        }
    }

    fn query<T: Copy>(file: &File, code: u32, input: &[u8]) -> io::Result<T> {
        let mut out = vec![0u8; size_of::<T>()];
        let returned = control(file, code, input, &mut out)?;
        out.truncate(returned as usize);
        read_struct(&out)
    }

    fn read_struct<T: Copy>(bytes: &[u8]) -> io::Result<T> {
        if bytes.len() < size_of::<T>() {
            return Err(io::Error::other("the driver returned a short structure"));
        }
        Ok(unsafe { read_unaligned(bytes.as_ptr().cast::<T>()) })
    }

    fn as_bytes<T>(value: &T) -> &[u8] {
        unsafe { std::slice::from_raw_parts((value as *const T).cast::<u8>(), size_of::<T>()) }
    }

    fn storage_descriptor(file: &File) -> io::Result<(bool, bool, String)> {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut out = vec![0u8; 1024];
        let returned = control(
            file,
            IOCTL_STORAGE_QUERY_PROPERTY,
            as_bytes(&query),
            &mut out,
        )? as usize;
        out.truncate(returned);
        let desc: STORAGE_DEVICE_DESCRIPTOR = read_struct(&out)?;
        let text = |offset: u32| -> String {
            if offset == 0 {
                return String::new();
            }
            let rest = out.get(offset as usize..).unwrap_or(&[]);
            let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            String::from_utf8_lossy(&rest[..end]).trim().to_string()
        };
        let model = format!(
            "{} {}",
            text(desc.VendorIdOffset),
            text(desc.ProductIdOffset)
        );
        Ok((
            desc.BusType == BusTypeUsb,
            desc.RemovableMedia != 0,
            model.trim().to_string(),
        ))
    }

    fn device_number(file: &File) -> io::Result<u32> {
        let number: STORAGE_DEVICE_NUMBER = query(file, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])?;
        Ok(number.DeviceNumber)
    }

    fn identity(file: &File, number: u32) -> io::Result<String> {
        let info: STORAGE_DEVICE_NUMBER_EX = query(file, IOCTL_STORAGE_GET_DEVICE_NUMBER_EX, &[])?;
        let guid = info.DeviceGuid;
        if info.DeviceNumber != number
            || (guid.data1 == 0 && guid.data2 == 0 && guid.data3 == 0 && guid.data4 == [0; 8])
        {
            return Err(io::Error::other(
                "the driver did not return a device identity",
            ));
        }
        Ok(format!(
            "{:08x}{:04x}{:04x}{:02x?}",
            guid.data1, guid.data2, guid.data3, guid.data4
        ))
    }

    fn length(file: &File) -> io::Result<u64> {
        let mut out = [0u8; 256];
        let returned = control(file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut out)? as usize;
        if returned < 32 {
            return Err(io::Error::other(
                "the driver returned a short disk geometry",
            ));
        }
        Ok(i64::from_le_bytes(out[24..32].try_into().expect("eight bytes")).max(0) as u64)
    }
}

#[cfg(unix)]
#[path = "usb_unix.rs"]
mod platform;

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::{Candidate, Resize, Stick, Target};

    const UNSUPPORTED: &str = "choosing a USB stick is not supported on this system; use --target-file FILE to write a file";

    pub fn candidates() -> Result<Vec<Candidate>, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn open(_id: &str) -> Result<Stick, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn lock_volumes(_stick: &mut Stick) -> Result<(), String> {
        Ok(())
    }

    pub fn refresh(_stick: &Stick) -> Result<(), String> {
        Ok(())
    }

    pub fn eject(_stick: Stick) -> Result<(), String> {
        Ok(())
    }

    pub fn shrink(_stick: &mut Stick, _target: &Target, _new_last: u64) -> Result<Resize, String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(not(any(windows, unix)))]
fn file_identity(_file: &File) -> std::io::Result<String> {
    Err(std::io::Error::other(
        "file identity is unavailable on this system",
    ))
}
