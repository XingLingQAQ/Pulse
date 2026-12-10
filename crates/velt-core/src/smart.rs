//! On-demand single-shot disk S.M.A.R.T. and NVMe health telemetry.
//!
//! Queries `\\.\PhysicalDriveN` only on explicit user request (never in the 1s
//! sampling loop), closes handles immediately, checks device power state to
//! avoid waking spun-down drives, and skips Intel RST / VMD RAID controllers
//! (`iaStorVD` / `iaStorAC`) to prevent controller-specific BSODs.

use std::ffi::c_void;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_DATA, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::GetDevicePowerState;
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;

const STORAGE_DEVICE_PROPERTY: u32 = 0;
const STORAGE_ADAPTER_PROPERTY: u32 = 1;
const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 49;
const STORAGE_DEVICE_TEMPERATURE_PROPERTY: u32 = 52;
const PROPERTY_STANDARD_QUERY: u32 = 0;

const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
const NVME_LOG_PAGE_HEALTH_INFO: u32 = 0x02;

const BUS_TYPE_SCSI: u32 = 1;
const BUS_TYPE_ATAPI: u32 = 2;
const BUS_TYPE_ATA: u32 = 3;
const BUS_TYPE_FIBRE: u32 = 6;
const BUS_TYPE_USB: u32 = 7;
const BUS_TYPE_RAID: u32 = 8;
const BUS_TYPE_ISCSI: u32 = 9;
const BUS_TYPE_SAS: u32 = 10;
const BUS_TYPE_SATA: u32 = 11;
const BUS_TYPE_NVME: u32 = 17;

/// Storage bus protocol reported by Windows storage property descriptors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskBusProtocol {
    Nvme,
    Sata,
    Usb,
    Scsi,
    Raid,
    Unknown,
}

impl DiskBusProtocol {
    pub const fn from_bus_type(bus_type: u32) -> Self {
        match bus_type {
            BUS_TYPE_NVME => Self::Nvme,
            BUS_TYPE_SATA | BUS_TYPE_ATA | BUS_TYPE_ATAPI => Self::Sata,
            BUS_TYPE_USB => Self::Usb,
            BUS_TYPE_SCSI | BUS_TYPE_SAS | BUS_TYPE_FIBRE | BUS_TYPE_ISCSI => Self::Scsi,
            BUS_TYPE_RAID => Self::Raid,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Usb => "USB",
            Self::Scsi => "SCSI",
            Self::Raid => "RAID",
            Self::Unknown => "未知",
        }
    }
}

/// Overall health / protection / degradation state for a physical drive query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartHealthStatus {
    Healthy,
    Warning,
    Critical,
    ProtectedSkipped,
    Sleeping,
    AccessDenied,
    Unavailable,
}

impl SmartHealthStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "健康",
            Self::Warning => "警告",
            Self::Critical => "异常",
            Self::ProtectedSkipped => "已跳过（控制器保护）",
            Self::Sleeping => "已休眠",
            Self::AccessDenied => "需管理员权限",
            Self::Unavailable => "不可用",
        }
    }
}

/// Result of a single-shot on-demand S.M.A.R.T. health query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSmartHealth {
    pub drive_index: u32,
    pub model: String,
    pub protocol: DiskBusProtocol,
    pub status: SmartHealthStatus,
    pub status_detail: String,
    pub remaining_life_percent: Option<u8>,
    pub temperature_celsius: Option<i32>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub data_read_bytes: Option<u64>,
    pub data_written_bytes: Option<u64>,
    pub media_errors: Option<u64>,
}

impl DiskSmartHealth {
    fn unavailable(
        drive_index: u32,
        model: String,
        protocol: DiskBusProtocol,
        detail: &str,
    ) -> Self {
        Self {
            drive_index,
            model,
            protocol,
            status: SmartHealthStatus::Unavailable,
            status_detail: detail.to_owned(),
            remaining_life_percent: None,
            temperature_celsius: None,
            power_on_hours: None,
            power_cycles: None,
            data_read_bytes: None,
            data_written_bytes: None,
            media_errors: None,
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: OwnedHandle exclusively owns a valid Win32 file/device handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Extracts the leading physical drive number from a PDH instance name (e.g. `"0 C:" -> Some(0)`).
pub fn parse_physical_drive_index(instance: &str) -> Option<u32> {
    let trimmed = instance.trim_start();
    let digit_end = trimmed
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if digit_end == 0 {
        return None;
    }
    if let Some(&next) = trimmed.as_bytes().get(digit_end)
        && !next.is_ascii_whitespace()
        && next != b':'
        && next != b'-'
    {
        return None;
    }
    trimmed[..digit_end].parse::<u32>().ok()
}

/// Returns `true` if the drive is behind an Intel RST / VMD / RAID controller where low-level
/// SMART/NVMe IOCTLs are unsafe and must be skipped.
pub(crate) fn is_protected_raid_controller(
    device_bus_type: u32,
    adapter_bus_type: u32,
    vendor: &str,
    product: &str,
    controller_driver: &str,
) -> bool {
    let driver_lower = controller_driver.to_ascii_lowercase();
    if driver_lower.contains("iastorvd")
        || driver_lower.contains("iastorac")
        || driver_lower.contains("iastoravc")
        || driver_lower.contains("iastorv")
        || driver_lower.contains("intel rst")
        || driver_lower.contains("vmd")
    {
        return true;
    }

    if device_bus_type == BUS_TYPE_RAID || adapter_bus_type == BUS_TYPE_RAID {
        return true;
    }

    let vp = format!("{} {}", vendor, product).to_ascii_lowercase();
    vp.contains("intel")
        && (vp.contains("raid")
            || vp.contains("vmd")
            || vp.contains("rst")
            || vp.contains("volume"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NvmeHealthParsed {
    pub critical_warning: u8,
    pub temperature_celsius: Option<i32>,
    pub remaining_life_percent: u8,
    pub available_spare_percent: u8,
    pub available_spare_threshold: u8,
    pub data_read_bytes: u64,
    pub data_written_bytes: u64,
    pub power_cycles: u64,
    pub power_on_hours: u64,
    pub media_errors: u64,
}

fn read_u128_le(buf: &[u8], offset: usize) -> u64 {
    let Some(slice) = buf.get(offset..offset + 16) else {
        return 0;
    };
    let Ok(arr): Result<[u8; 16], _> = slice.try_into() else {
        return 0;
    };
    u128::from_le_bytes(arr).min(u64::MAX as u128) as u64
}

/// Parses the 512-byte NVMe SMART / Health Information Log (Log Page `0x02`).
pub(crate) fn parse_nvme_health_log(buf: &[u8; 512]) -> NvmeHealthParsed {
    let critical_warning = buf[0];
    let temp_kelvin = u16::from_le_bytes([buf[1], buf[2]]);
    let temperature_celsius = if temp_kelvin > 0 {
        Some(i32::from(temp_kelvin) - 273)
    } else {
        None
    };
    let available_spare_percent = buf[3].min(100);
    let available_spare_threshold = buf[4].min(100);
    let percentage_used = buf[5];
    let remaining_life_percent = 100u8.saturating_sub(percentage_used);

    // NVMe Data Units Read/Written are reported in units of 1,000 * 512 bytes = 512,000 bytes.
    const NVME_DATA_UNIT_BYTES: u64 = 512_000;
    let data_read_bytes = read_u128_le(buf, 32).saturating_mul(NVME_DATA_UNIT_BYTES);
    let data_written_bytes = read_u128_le(buf, 48).saturating_mul(NVME_DATA_UNIT_BYTES);
    let power_cycles = read_u128_le(buf, 112);
    let power_on_hours = read_u128_le(buf, 128);
    let media_errors = read_u128_le(buf, 160);

    NvmeHealthParsed {
        critical_warning,
        temperature_celsius,
        remaining_life_percent,
        available_spare_percent,
        available_spare_threshold,
        data_read_bytes,
        data_written_bytes,
        power_cycles,
        power_on_hours,
        media_errors,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AtaSmartParsed {
    pub temperature_celsius: Option<i32>,
    pub remaining_life_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub media_errors: Option<u64>,
    pub data_written_bytes: Option<u64>,
    pub data_read_bytes: Option<u64>,
}

/// Parses a 512-byte ATA SMART attribute page (`SMART_RCV_DRIVE_DATA`).
pub(crate) fn parse_ata_smart_attributes(buf: &[u8; 512]) -> AtaSmartParsed {
    let mut out = AtaSmartParsed::default();
    // Standard ATA SMART attribute table: 2-byte revision + up to 30 entries of 12 bytes each.
    for i in 0..30 {
        let base = 2 + i * 12;
        let id = buf[base];
        if id == 0 {
            continue;
        }
        let current = buf[base + 3];
        let raw = u64::from_le_bytes([
            buf[base + 5],
            buf[base + 6],
            buf[base + 7],
            buf[base + 8],
            buf[base + 9],
            buf[base + 10],
            0,
            0,
        ]);
        match id {
            0x09 => {
                out.power_on_hours = Some(raw & 0xFFFF_FFFF);
            }
            0x0C => {
                out.power_cycles = Some(raw & 0xFFFF_FFFF);
            }
            0xC2 | 0xBE => {
                let temp = i32::from(buf[base + 5]);
                if (-40..=150).contains(&temp) && (id == 0xC2 || out.temperature_celsius.is_none())
                {
                    out.temperature_celsius = Some(temp);
                }
            }
            0xE7 | 0xE9 | 0xCA => {
                if current <= 100 && (id == 0xE7 || out.remaining_life_percent.is_none()) {
                    out.remaining_life_percent = Some(current);
                }
            }
            0xC5 | 0xC6 => {
                let errs = raw & 0xFFFF_FFFF;
                out.media_errors = Some(out.media_errors.unwrap_or(0).saturating_add(errs));
            }
            0xF1 => {
                // Total LBAs Written (512 bytes/sector)
                out.data_written_bytes = Some(raw.saturating_mul(512));
            }
            0xF2 => {
                // Total LBAs Read (512 bytes/sector)
                out.data_read_bytes = Some(raw.saturating_mul(512));
            }
            _ => {}
        }
    }
    out
}

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 4],
}

#[repr(C)]
struct StorageDeviceDescriptorHeader {
    version: u32,
    size: u32,
    device_type: u8,
    device_type_modifier: u8,
    removable_media: u8,
    command_queueing: u8,
    vendor_id_offset: u32,
    product_id_offset: u32,
    product_revision_offset: u32,
    serial_number_offset: u32,
    bus_type: u32,
    raw_properties_length: u32,
}

#[repr(C)]
struct StorageAdapterDescriptor {
    version: u32,
    size: u32,
    maximum_transfer_length: u32,
    maximum_physical_pages: u32,
    alignment_mask: u32,
    adapter_uses_pio: u8,
    adapter_scans_down: u8,
    command_queueing: u8,
    accelerated_transfer: u8,
    bus_type: u8,
    bus_major_version: u16,
    bus_minor_version: u16,
    srb_type: u8,
    address_type: u8,
}

#[repr(C)]
struct StorageTemperatureInfo {
    index: u16,
    temperature: i16,
    over_threshold: i16,
    under_threshold: i16,
    over_threshold_changeable: u8,
    under_threshold_changeable: u8,
    event_generated: u8,
    reserved0: u8,
    reserved1: u32,
}

#[repr(C)]
struct StorageTemperatureDataDescriptor {
    version: u32,
    size: u32,
    critical_temperature: i16,
    warning_temperature: i16,
    info_count: u16,
    reserved0: [u8; 2],
    reserved1: [u32; 2],
    temperature_info: [StorageTemperatureInfo; 1],
}

#[repr(C)]
struct StorageProtocolSpecificData {
    protocol_type: u32,
    data_type: u32,
    protocol_data_request_value: u32,
    protocol_data_request_sub_value: u32,
    protocol_data_offset: u32,
    protocol_data_length: u32,
    fixed_protocol_return_data: u32,
    protocol_data_request_sub_value2: u32,
    protocol_data_request_sub_value3: u32,
    protocol_data_request_sub_value4: u32,
}

#[repr(C)]
struct StorageProtocolQueryBuffer {
    property_id: u32,
    query_type: u32,
    protocol_specific: StorageProtocolSpecificData,
    data: [u8; 512],
}

#[repr(C)]
struct StorageProtocolDataDescriptor {
    version: u32,
    size: u32,
    protocol_specific: StorageProtocolSpecificData,
    data: [u8; 512],
}

#[repr(C)]
struct StoragePredictFailure {
    predict_failure: u32,
    vendor_specific: [u8; 512],
}

#[repr(C, packed(1))]
struct IdeRegs {
    b_features_reg: u8,
    b_sector_count_reg: u8,
    b_sector_number_reg: u8,
    b_cyl_low_reg: u8,
    b_cyl_high_reg: u8,
    b_drive_head_reg: u8,
    b_command_reg: u8,
    b_reserved: u8,
}

#[repr(C, packed(1))]
struct SendCmdInParams {
    c_buffer_size: u32,
    ir_drive_regs: IdeRegs,
    b_drive_number: u8,
    b_reserved: [u8; 3],
    dw_reserved: [u32; 4],
    b_buffer: [u8; 1],
}

#[repr(C, packed(1))]
struct DriverStatus {
    b_driver_error: u8,
    b_ide_error: u8,
    b_reserved: [u8; 2],
    dw_reserved: [u32; 2],
}

#[repr(C, packed(1))]
struct SendCmdOutParams {
    c_buffer_size: u32,
    driver_status: DriverStatus,
    b_buffer: [u8; 512],
}

fn read_c_str(buf: &[u8], offset: u32) -> String {
    let off = offset as usize;
    if off == 0 || off >= buf.len() {
        return String::new();
    }
    let slice = &buf[off..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_owned()
}

fn read_reg_sz(subkey: PCWSTR, value_name: PCWSTR) -> Option<String> {
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    // SAFETY: RegOpenKeyExW opens an HKLM read-only key handle.
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, Some(0), KEY_READ, &mut hkey) };
    if status.0 != 0 {
        return None;
    }
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    // SAFETY: querying required buffer size for REG_SZ registry value.
    let probe = unsafe {
        RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if probe.0 != 0 || reg_type != REG_SZ || byte_len == 0 || byte_len > 4096 {
        // SAFETY: hkey was opened by RegOpenKeyExW.
        let _ = unsafe { RegCloseKey(hkey) };
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    // SAFETY: buf has byte_len bytes available for RegQueryValueExW.
    let read = unsafe {
        RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut byte_len),
        )
    };
    // SAFETY: hkey was opened by RegOpenKeyExW.
    let _ = unsafe { RegCloseKey(hkey) };
    if read.0 != 0
        || reg_type != REG_SZ
        || byte_len == 0
        || !byte_len.is_multiple_of(2)
        || byte_len as usize > buf.len() * 2
    {
        return None;
    }
    Some(crate::decode_utf16_nul(&buf[..byte_len as usize / 2]))
}

fn detect_controller_driver_for_drive(drive_index: u32) -> Option<String> {
    let idx_str = HSTRING::from(drive_index.to_string());
    let pnp_id = read_reg_sz(
        w!("SYSTEM\\CurrentControlSet\\Services\\disk\\Enum"),
        PCWSTR(idx_str.as_ptr()),
    )
    .filter(|id| !id.is_empty())?;
    // Check the disk's own Service and Enum entries, plus known RST services.
    let disk_enum_key = HSTRING::from(format!("SYSTEM\\CurrentControlSet\\Enum\\{pnp_id}"));
    let svc =
        read_reg_sz(PCWSTR(disk_enum_key.as_ptr()), w!("Service")).filter(|svc| !svc.is_empty())?;
    if svc.to_ascii_lowercase().contains("iastor") {
        return Some(svc);
    }
    // Check if iaStorVD or iaStorAC has active enumerated controllers in the system.
    for service in ["iaStorVD", "iaStorAC"] {
        let enum_subkey = HSTRING::from(format!(
            "SYSTEM\\CurrentControlSet\\Services\\{service}\\Enum"
        ));
        if let Some(inst) = read_reg_sz(PCWSTR(enum_subkey.as_ptr()), w!("0"))
            && !inst.is_empty()
            && pnp_id.to_ascii_lowercase().contains("raid")
        {
            return Some(service.to_owned());
        }
        // Also check parent PCI/SCSI device if disk PnP ID starts with SCSI\Disk.
        if let Some(parent_id) = read_reg_sz(PCWSTR(disk_enum_key.as_ptr()), w!("ParentIdPrefix"))
            && !parent_id.is_empty()
            && read_reg_sz(PCWSTR(enum_subkey.as_ptr()), w!("0")).is_some()
        {
            return Some(service.to_owned());
        }
    }
    Some(svc)
}

fn open_physical_drive(drive_index: u32, access: u32) -> Result<OwnedHandle, u32> {
    let path = HSTRING::from(format!("\\\\.\\PhysicalDrive{drive_index}"));
    // SAFETY: CreateFileW opens a standard Win32 physical drive device path.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    match handle {
        Ok(h) if h != INVALID_HANDLE_VALUE && !h.is_invalid() => Ok(OwnedHandle(h)),
        // SAFETY: GetLastError reads the calling thread's last Win32 error code.
        Ok(_) => Err(unsafe { windows::Win32::Foundation::GetLastError().0 }),
        Err(e) => Err(e.code().0 as u32 & 0xFFFF),
    }
}

type DeviceInfo = (String, u32, u32, String, String);

fn query_device_and_adapter_info(handle: HANDLE) -> Option<DeviceInfo> {
    let mut query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0; 4],
    };
    let mut out_buf = [0u8; 1024];
    let mut bytes_ret = 0u32;
    // SAFETY: query and out_buf are valid stack buffers for IOCTL_STORAGE_QUERY_PROPERTY.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw mut query).cast::<c_void>()),
            size_of::<StoragePropertyQuery>() as u32,
            Some(out_buf.as_mut_ptr().cast::<c_void>()),
            out_buf.len() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    if ok.is_err()
        || !(size_of::<StorageDeviceDescriptorHeader>()..=out_buf.len())
            .contains(&(bytes_ret as usize))
    {
        return None;
    }
    let (model, dev_bus, vendor, product) = {
        // SAFETY: bytes_ret >= size_of::<StorageDeviceDescriptorHeader>(), reading unaligned header.
        let desc = unsafe {
            std::ptr::read_unaligned(out_buf.as_ptr().cast::<StorageDeviceDescriptorHeader>())
        };
        if desc.size < size_of::<StorageDeviceDescriptorHeader>() as u32
            || desc.size > bytes_ret
            || desc.version < size_of::<StorageDeviceDescriptorHeader>() as u32
            || desc.version > bytes_ret
        {
            return None;
        }
        let valid_len = desc.size as usize;
        let vendor = read_c_str(&out_buf[..valid_len], desc.vendor_id_offset);
        let product = read_c_str(&out_buf[..valid_len], desc.product_id_offset);
        let model = if product.is_empty() {
            vendor.clone()
        } else if vendor.is_empty()
            || product
                .to_ascii_lowercase()
                .starts_with(&vendor.to_ascii_lowercase())
        {
            product.clone()
        } else {
            format!("{vendor} {product}")
        };
        (model, desc.bus_type, vendor, product)
    };

    if is_protected_raid_controller(dev_bus, 0, &vendor, &product, "") {
        return Some((model, dev_bus, BUS_TYPE_RAID, vendor, product));
    }
    query.property_id = STORAGE_ADAPTER_PROPERTY;
    let mut adapter_desc = StorageAdapterDescriptor {
        version: 0,
        size: 0,
        maximum_transfer_length: 0,
        maximum_physical_pages: 0,
        alignment_mask: 0,
        adapter_uses_pio: 0,
        adapter_scans_down: 0,
        command_queueing: 0,
        accelerated_transfer: 0,
        bus_type: 0,
        bus_major_version: 0,
        bus_minor_version: 0,
        srb_type: 0,
        address_type: 0,
    };
    bytes_ret = 0;
    // SAFETY: query and adapter_desc are valid stack buffers for StorageAdapterProperty.
    let ok_adapter = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw mut query).cast::<c_void>()),
            size_of::<StoragePropertyQuery>() as u32,
            Some((&raw mut adapter_desc).cast::<c_void>()),
            size_of::<StorageAdapterDescriptor>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    if ok_adapter.is_err()
        || bytes_ret as usize != size_of::<StorageAdapterDescriptor>()
        || adapter_desc.size != bytes_ret
        || adapter_desc.version < size_of::<StorageAdapterDescriptor>() as u32
    {
        return None;
    }
    let adapter_bus = u32::from(adapter_desc.bus_type);
    Some((model, dev_bus, adapter_bus, vendor, product))
}

fn query_storage_temperature(handle: HANDLE) -> Option<i32> {
    let mut query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_TEMPERATURE_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0; 4],
    };
    let mut out = StorageTemperatureDataDescriptor {
        version: 0,
        size: 0,
        critical_temperature: 0,
        warning_temperature: 0,
        info_count: 0,
        reserved0: [0; 2],
        reserved1: [0; 2],
        temperature_info: [StorageTemperatureInfo {
            index: 0,
            temperature: 0,
            over_threshold: 0,
            under_threshold: 0,
            over_threshold_changeable: 0,
            under_threshold_changeable: 0,
            event_generated: 0,
            reserved0: 0,
            reserved1: 0,
        }],
    };
    let mut bytes_ret = 0u32;
    // SAFETY: query and out are valid stack buffers for StorageDeviceTemperatureProperty.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw mut query).cast::<c_void>()),
            size_of::<StoragePropertyQuery>() as u32,
            Some((&raw mut out).cast::<c_void>()),
            size_of::<StorageTemperatureDataDescriptor>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    if ok.is_ok() {
        return parse_temperature_response(&out, bytes_ret);
    }
    None
}

fn parse_temperature_response(
    out: &StorageTemperatureDataDescriptor,
    bytes_ret: u32,
) -> Option<i32> {
    if bytes_ret as usize == size_of::<StorageTemperatureDataDescriptor>()
        && out.size == bytes_ret
        && out.version == size_of::<StorageTemperatureDataDescriptor>() as u32
        && out.info_count == 1
    {
        let temp = i32::from(out.temperature_info[0].temperature);
        if (-40..=150).contains(&temp) {
            return Some(temp);
        }
    }
    None
}

fn query_nvme_health_ioctl(handle: HANDLE) -> Result<NvmeHealthParsed, u32> {
    let mut in_buf = StorageProtocolQueryBuffer {
        property_id: STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        protocol_specific: StorageProtocolSpecificData {
            protocol_type: PROTOCOL_TYPE_NVME,
            data_type: NVME_DATA_TYPE_LOG_PAGE,
            protocol_data_request_value: NVME_LOG_PAGE_HEALTH_INFO,
            protocol_data_request_sub_value: 0,
            protocol_data_offset: size_of::<StorageProtocolSpecificData>() as u32,
            protocol_data_length: 512,
            fixed_protocol_return_data: 0,
            protocol_data_request_sub_value2: 0,
            protocol_data_request_sub_value3: 0,
            protocol_data_request_sub_value4: 0,
        },
        data: [0; 512],
    };
    let mut out_buf = StorageProtocolDataDescriptor {
        version: 0,
        size: 0,
        protocol_specific: StorageProtocolSpecificData {
            protocol_type: 0,
            data_type: 0,
            protocol_data_request_value: 0,
            protocol_data_request_sub_value: 0,
            protocol_data_offset: 0,
            protocol_data_length: 0,
            fixed_protocol_return_data: 0,
            protocol_data_request_sub_value2: 0,
            protocol_data_request_sub_value3: 0,
            protocol_data_request_sub_value4: 0,
        },
        data: [0; 512],
    };
    let mut bytes_ret = 0u32;
    // SAFETY: in_buf and out_buf match STORAGE_PROPERTY_QUERY + STORAGE_PROTOCOL_SPECIFIC_DATA layout.
    let res = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw mut in_buf).cast::<c_void>()),
            size_of::<StorageProtocolQueryBuffer>() as u32,
            Some((&raw mut out_buf).cast::<c_void>()),
            size_of::<StorageProtocolDataDescriptor>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    if let Err(e) = res {
        return Err(e.code().0 as u32 & 0xFFFF);
    }
    parse_nvme_response(&out_buf, bytes_ret).ok_or(ERROR_INVALID_DATA.0)
}

fn query_predict_failure(handle: HANDLE) -> Option<bool> {
    let mut out = StoragePredictFailure {
        predict_failure: 0,
        vendor_specific: [0; 512],
    };
    let mut bytes_ret = 0u32;
    // SAFETY: out is a valid stack buffer for IOCTL_STORAGE_PREDICT_FAILURE.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_PREDICT_FAILURE,
            None,
            0,
            Some((&raw mut out).cast::<c_void>()),
            size_of::<StoragePredictFailure>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    ok.ok()?;
    parse_predict_failure_response(&out, bytes_ret)
}

fn query_ata_smart_ioctl(handle: HANDLE, drive_index: u32) -> Result<AtaSmartParsed, u32> {
    let mut in_params = SendCmdInParams {
        c_buffer_size: 512,
        ir_drive_regs: IdeRegs {
            b_features_reg: 0xD0, // READ_ATTRIBUTES
            b_sector_count_reg: 1,
            b_sector_number_reg: 1,
            b_cyl_low_reg: 0x4F,
            b_cyl_high_reg: 0xC2,
            b_drive_head_reg: 0xA0 | (((drive_index & 1) as u8) << 4),
            b_command_reg: 0xB0, // SMART_CMD
            b_reserved: 0,
        },
        b_drive_number: (drive_index & 0xFF) as u8,
        b_reserved: [0; 3],
        dw_reserved: [0; 4],
        b_buffer: [0],
    };
    let mut out_params = SendCmdOutParams {
        c_buffer_size: 0,
        driver_status: DriverStatus {
            b_driver_error: 0,
            b_ide_error: 0,
            b_reserved: [0; 2],
            dw_reserved: [0; 2],
        },
        b_buffer: [0; 512],
    };
    let mut bytes_ret = 0u32;
    // SAFETY: in_params and out_params match packed Win32 SENDCMDINPARAMS / SENDCMDOUTPARAMS ABI.
    let res = unsafe {
        DeviceIoControl(
            handle,
            SMART_RCV_DRIVE_DATA,
            Some((&raw mut in_params).cast::<c_void>()),
            (size_of::<SendCmdInParams>() - 1) as u32,
            Some((&raw mut out_params).cast::<c_void>()),
            size_of::<SendCmdOutParams>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };
    if let Err(e) = res {
        return Err(e.code().0 as u32 & 0xFFFF);
    }
    parse_ata_response(&out_params, bytes_ret).ok_or(ERROR_INVALID_DATA.0)
}

fn parse_nvme_response(
    out: &StorageProtocolDataDescriptor,
    bytes_ret: u32,
) -> Option<NvmeHealthParsed> {
    let header_len = std::mem::offset_of!(StorageProtocolDataDescriptor, data);
    let returned = bytes_ret as usize;
    let protocol = &out.protocol_specific;
    if !(header_len..=size_of::<StorageProtocolDataDescriptor>()).contains(&returned)
        || out.version as usize != header_len
        || out.size as usize != header_len
        || protocol.protocol_type != PROTOCOL_TYPE_NVME
        || protocol.data_type != NVME_DATA_TYPE_LOG_PAGE
        || protocol.protocol_data_offset < size_of::<StorageProtocolSpecificData>() as u32
        || protocol.protocol_data_length < 512
    {
        return None;
    }
    let start = std::mem::offset_of!(StorageProtocolDataDescriptor, protocol_specific)
        .checked_add(protocol.protocol_data_offset as usize)?;
    let end = start.checked_add(protocol.protocol_data_length as usize)?;
    if end > returned {
        return None;
    }
    let data_start = start.checked_sub(header_len)?;
    let log: &[u8; 512] = out
        .data
        .get(data_start..data_start.checked_add(512)?)?
        .try_into()
        .ok()?;
    if log.iter().all(|&byte| byte == 0) {
        return None;
    }
    Some(parse_nvme_health_log(log))
}

fn parse_ata_response(out: &SendCmdOutParams, bytes_ret: u32) -> Option<AtaSmartParsed> {
    if bytes_ret as usize != size_of::<SendCmdOutParams>()
        || out.c_buffer_size != 512
        || out.driver_status.b_driver_error != 0
        || out.driver_status.b_ide_error != 0
        || out.b_buffer.iter().all(|&byte| byte == 0)
    {
        return None;
    }
    Some(parse_ata_smart_attributes(&out.b_buffer))
}

fn parse_predict_failure_response(out: &StoragePredictFailure, bytes_ret: u32) -> Option<bool> {
    (bytes_ret as usize == size_of::<StoragePredictFailure>()).then_some(out.predict_failure != 0)
}

/// Performs an on-demand single-shot S.M.A.R.T. / NVMe health query for `\\.\PhysicalDrive{drive_index}`.
pub fn query_disk_smart_health(drive_index: u32) -> DiskSmartHealth {
    query_disk_smart_health_with(drive_index, &WindowsSmartIo)
}

trait SmartIo {
    type Handle;
    fn open(&self, drive: u32, access: u32) -> Result<Self::Handle, u32>;
    fn power_on(&self, handle: &Self::Handle) -> Option<bool>;
    fn device_info(&self, handle: &Self::Handle) -> Option<DeviceInfo>;
    fn controller_driver(&self, drive: u32) -> Option<String>;
    fn temperature(&self, handle: &Self::Handle) -> Option<i32>;
    fn nvme(&self, handle: &Self::Handle) -> Result<NvmeHealthParsed, u32>;
    fn predict_failure(&self, handle: &Self::Handle) -> Option<bool>;
    fn ata(&self, handle: &Self::Handle, drive: u32) -> Result<AtaSmartParsed, u32>;
}

struct WindowsSmartIo;

impl SmartIo for WindowsSmartIo {
    type Handle = OwnedHandle;

    fn open(&self, drive: u32, access: u32) -> Result<OwnedHandle, u32> {
        open_physical_drive(drive, access)
    }
    fn power_on(&self, handle: &OwnedHandle) -> Option<bool> {
        let mut is_on = BOOL(0);
        // SAFETY: handle is live and is_on is writable for the synchronous power query.
        unsafe { GetDevicePowerState(handle.0, &mut is_on) }
            .as_bool()
            .then_some(is_on.as_bool())
    }
    fn device_info(&self, handle: &OwnedHandle) -> Option<DeviceInfo> {
        query_device_and_adapter_info(handle.0)
    }
    fn controller_driver(&self, drive: u32) -> Option<String> {
        detect_controller_driver_for_drive(drive)
    }
    fn temperature(&self, handle: &OwnedHandle) -> Option<i32> {
        query_storage_temperature(handle.0)
    }
    fn nvme(&self, handle: &OwnedHandle) -> Result<NvmeHealthParsed, u32> {
        query_nvme_health_ioctl(handle.0)
    }
    fn predict_failure(&self, handle: &OwnedHandle) -> Option<bool> {
        query_predict_failure(handle.0)
    }
    fn ata(&self, handle: &OwnedHandle, drive: u32) -> Result<AtaSmartParsed, u32> {
        query_ata_smart_ioctl(handle.0, drive)
    }
}

fn query_disk_smart_health_with(drive_index: u32, io: &impl SmartIo) -> DiskSmartHealth {
    let default_model = format!("物理磁盘 {drive_index}");

    // Open with zero access first to check power state and basic descriptors without waking sleeping drives.
    let meta_handle = match io.open(drive_index, 0) {
        Ok(h) => h,
        Err(err) if err == ERROR_ACCESS_DENIED.0 => {
            return DiskSmartHealth {
                drive_index,
                model: default_model,
                protocol: DiskBusProtocol::Unknown,
                status: SmartHealthStatus::AccessDenied,
                status_detail: "需要管理员权限才能读取磁盘健康信息".to_owned(),
                remaining_life_percent: None,
                temperature_celsius: None,
                power_on_hours: None,
                power_cycles: None,
                data_read_bytes: None,
                data_written_bytes: None,
                media_errors: None,
            };
        }
        Err(_) => {
            return DiskSmartHealth::unavailable(
                drive_index,
                default_model,
                DiskBusProtocol::Unknown,
                "无法打开物理磁盘设备",
            );
        }
    };

    let power_on = io.power_on(&meta_handle);
    if power_on.is_none() {
        return DiskSmartHealth::unavailable(
            drive_index,
            default_model,
            DiskBusProtocol::Unknown,
            "无法确认磁盘电源状态，已跳过查询",
        );
    }
    if power_on == Some(false) {
        return DiskSmartHealth {
            drive_index,
            model: default_model,
            protocol: DiskBusProtocol::Unknown,
            status: SmartHealthStatus::Sleeping,
            status_detail: "磁盘处于休眠或停转状态，已跳过查询以避免唤醒".to_owned(),
            remaining_life_percent: None,
            temperature_celsius: None,
            power_on_hours: None,
            power_cycles: None,
            data_read_bytes: None,
            data_written_bytes: None,
            media_errors: None,
        };
    }

    let Some(controller_driver) = io.controller_driver(drive_index) else {
        return DiskSmartHealth::unavailable(
            drive_index,
            default_model,
            DiskBusProtocol::Unknown,
            "无法确认磁盘控制器，已跳过查询",
        );
    };
    if is_protected_raid_controller(0, 0, "", "", &controller_driver) {
        let mut health = DiskSmartHealth::unavailable(
            drive_index,
            default_model,
            DiskBusProtocol::Unknown,
            "已跳过此磁盘的健康查询，以保护设备",
        );
        health.status = SmartHealthStatus::ProtectedSkipped;
        return health;
    }
    let Some((raw_model, dev_bus, adapter_bus, vendor, product)) = io.device_info(&meta_handle)
    else {
        return DiskSmartHealth::unavailable(
            drive_index,
            default_model,
            DiskBusProtocol::Unknown,
            "无法确认磁盘控制器，已跳过查询",
        );
    };
    let model = if raw_model.is_empty() {
        default_model
    } else {
        raw_model
    };
    let protocol = DiskBusProtocol::from_bus_type(dev_bus);
    if protocol == DiskBusProtocol::Unknown
        || DiskBusProtocol::from_bus_type(adapter_bus) == DiskBusProtocol::Unknown
    {
        return DiskSmartHealth::unavailable(
            drive_index,
            model,
            protocol,
            "无法确认磁盘控制器，已跳过查询",
        );
    }

    // BSOD protection: skip low-level SMART / NVMe health IOCTLs behind Intel RST / VMD / RAID.
    if is_protected_raid_controller(dev_bus, adapter_bus, &vendor, &product, &controller_driver) {
        return DiskSmartHealth {
            drive_index,
            model,
            protocol,
            status: SmartHealthStatus::ProtectedSkipped,
            status_detail: "检测到 Intel RST / VMD 或 RAID 控制器，已安全跳过底层查询".to_owned(),
            remaining_life_percent: None,
            temperature_celsius: None,
            power_on_hours: None,
            power_cycles: None,
            data_read_bytes: None,
            data_written_bytes: None,
            media_errors: None,
        };
    }

    drop(meta_handle);

    // Open with read/write access for StorageDeviceProtocolSpecificProperty / SMART_RCV_DRIVE_DATA.
    let io_handle = match io.open(drive_index, GENERIC_READ.0 | GENERIC_WRITE.0) {
        Ok(h) => h,
        Err(err) if err == ERROR_ACCESS_DENIED.0 => {
            return DiskSmartHealth {
                drive_index,
                model,
                protocol,
                status: SmartHealthStatus::AccessDenied,
                status_detail: "需要管理员权限才能读取 S.M.A.R.T. 健康详情".to_owned(),
                remaining_life_percent: None,
                temperature_celsius: None,
                power_on_hours: None,
                power_cycles: None,
                data_read_bytes: None,
                data_written_bytes: None,
                media_errors: None,
            };
        }
        Err(_) => {
            return DiskSmartHealth::unavailable(
                drive_index,
                model,
                protocol,
                "设备不支持读写句柄访问",
            );
        }
    };

    if io.power_on(&io_handle) != Some(true) {
        return DiskSmartHealth::unavailable(
            drive_index,
            model,
            protocol,
            "无法确认磁盘处于工作状态，已跳过查询",
        );
    }
    let fallback_temp = io.temperature(&io_handle);

    if protocol == DiskBusProtocol::Nvme {
        match io.nvme(&io_handle) {
            Ok(nvme) => {
                let status = if nvme.critical_warning != 0 || nvme.remaining_life_percent <= 5 {
                    SmartHealthStatus::Critical
                } else if nvme.remaining_life_percent <= 20
                    || nvme.media_errors > 0
                    || nvme.available_spare_percent < nvme.available_spare_threshold
                {
                    SmartHealthStatus::Warning
                } else {
                    SmartHealthStatus::Healthy
                };
                return DiskSmartHealth {
                    drive_index,
                    model,
                    protocol,
                    status,
                    status_detail: status.label().to_owned(),
                    remaining_life_percent: Some(nvme.remaining_life_percent),
                    temperature_celsius: nvme.temperature_celsius.or(fallback_temp),
                    power_on_hours: Some(nvme.power_on_hours),
                    power_cycles: Some(nvme.power_cycles),
                    data_read_bytes: Some(nvme.data_read_bytes),
                    data_written_bytes: Some(nvme.data_written_bytes),
                    media_errors: Some(nvme.media_errors),
                };
            }
            Err(err) if err == ERROR_ACCESS_DENIED.0 => {
                return DiskSmartHealth {
                    drive_index,
                    model,
                    protocol,
                    status: SmartHealthStatus::AccessDenied,
                    status_detail: "需要管理员权限才能读取 NVMe 健康日志".to_owned(),
                    remaining_life_percent: None,
                    temperature_celsius: fallback_temp,
                    power_on_hours: None,
                    power_cycles: None,
                    data_read_bytes: None,
                    data_written_bytes: None,
                    media_errors: None,
                };
            }
            Err(_) => {}
        }
    }

    let predict_fail = io.predict_failure(&io_handle);
    if let Ok(ata) = io.ata(&io_handle, drive_index) {
        let status = if predict_fail == Some(true) || ata.remaining_life_percent == Some(0) {
            SmartHealthStatus::Critical
        } else if ata.media_errors.unwrap_or(0) > 0
            || ata.remaining_life_percent.is_some_and(|p| p <= 20)
        {
            SmartHealthStatus::Warning
        } else {
            SmartHealthStatus::Healthy
        };
        return DiskSmartHealth {
            drive_index,
            model,
            protocol,
            status,
            status_detail: status.label().to_owned(),
            remaining_life_percent: ata.remaining_life_percent,
            temperature_celsius: ata.temperature_celsius.or(fallback_temp),
            power_on_hours: ata.power_on_hours,
            power_cycles: ata.power_cycles,
            data_read_bytes: ata.data_read_bytes,
            data_written_bytes: ata.data_written_bytes,
            media_errors: ata.media_errors,
        };
    }

    if fallback_temp.is_some() || predict_fail.is_some() {
        let status = match predict_fail {
            Some(true) => SmartHealthStatus::Critical,
            Some(false) => SmartHealthStatus::Healthy,
            None => SmartHealthStatus::Unavailable,
        };
        return DiskSmartHealth {
            drive_index,
            model,
            protocol,
            status,
            status_detail: "仅支持基础健康与温度".to_owned(),
            remaining_life_percent: None,
            temperature_celsius: fallback_temp,
            power_on_hours: None,
            power_cycles: None,
            data_read_bytes: None,
            data_written_bytes: None,
            media_errors: None,
        };
    }

    DiskSmartHealth::unavailable(
        drive_index,
        model,
        protocol,
        "当前设备或桥接芯片未暴露 S.M.A.R.T. 数据",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockIo {
        calls: std::cell::RefCell<Vec<&'static str>>,
        power: Option<bool>,
        driver: Option<&'static str>,
        bus: Option<u32>,
    }

    impl Default for MockIo {
        fn default() -> Self {
            Self {
                calls: Default::default(),
                power: Some(true),
                driver: Some("disk"),
                bus: Some(BUS_TYPE_SATA),
            }
        }
    }

    impl SmartIo for MockIo {
        type Handle = ();
        fn open(&self, _: u32, access: u32) -> Result<(), u32> {
            self.calls.borrow_mut().push(if access == 0 {
                "open-meta"
            } else {
                "open-data"
            });
            Ok(())
        }
        fn power_on(&self, _: &()) -> Option<bool> {
            self.calls.borrow_mut().push("power");
            self.power
        }
        fn device_info(&self, _: &()) -> Option<DeviceInfo> {
            self.calls.borrow_mut().push("descriptors");
            self.bus
                .map(|bus| (String::new(), bus, bus, String::new(), String::new()))
        }
        fn controller_driver(&self, _: u32) -> Option<String> {
            self.calls.borrow_mut().push("controller");
            self.driver.map(str::to_owned)
        }
        fn temperature(&self, _: &()) -> Option<i32> {
            self.calls.borrow_mut().push("temperature");
            Some(30)
        }
        fn nvme(&self, _: &()) -> Result<NvmeHealthParsed, u32> {
            self.calls.borrow_mut().push("nvme");
            Err(ERROR_INVALID_DATA.0)
        }
        fn predict_failure(&self, _: &()) -> Option<bool> {
            self.calls.borrow_mut().push("predict");
            None
        }
        fn ata(&self, _: &(), _: u32) -> Result<AtaSmartParsed, u32> {
            self.calls.borrow_mut().push("ata");
            Err(ERROR_INVALID_DATA.0)
        }
    }

    #[test]
    fn sleeping_and_unknown_power_issue_no_ioctl() {
        for (power, status) in [
            (Some(false), SmartHealthStatus::Sleeping),
            (None, SmartHealthStatus::Unavailable),
        ] {
            let io = MockIo {
                power,
                ..Default::default()
            };
            assert_eq!(query_disk_smart_health_with(0, &io).status, status);
            assert_eq!(*io.calls.borrow(), ["open-meta", "power"]);
        }
    }

    #[test]
    fn protected_or_unknown_controller_stops_before_device_ioctl() {
        for (driver, status) in [
            (Some("iaStorVD"), SmartHealthStatus::ProtectedSkipped),
            (None, SmartHealthStatus::Unavailable),
        ] {
            let io = MockIo {
                driver,
                ..Default::default()
            };
            assert_eq!(query_disk_smart_health_with(0, &io).status, status);
            assert_eq!(*io.calls.borrow(), ["open-meta", "power", "controller"]);
        }
    }

    #[test]
    fn raid_or_failed_descriptors_issue_no_health_ioctl() {
        for (bus, status) in [
            (Some(BUS_TYPE_RAID), SmartHealthStatus::ProtectedSkipped),
            (Some(0), SmartHealthStatus::Unavailable),
            (None, SmartHealthStatus::Unavailable),
        ] {
            let io = MockIo {
                bus,
                ..Default::default()
            };
            assert_eq!(query_disk_smart_health_with(0, &io).status, status);
            assert_eq!(
                *io.calls.borrow(),
                ["open-meta", "power", "controller", "descriptors"]
            );
        }
    }

    #[test]
    fn temperature_alone_is_not_evidence_of_health() {
        let io = MockIo::default();
        let health = query_disk_smart_health_with(0, &io);
        assert_eq!(health.status, SmartHealthStatus::Unavailable);
        assert_eq!(health.temperature_celsius, Some(30));
        assert_eq!(
            *io.calls.borrow(),
            [
                "open-meta",
                "power",
                "controller",
                "descriptors",
                "open-data",
                "power",
                "temperature",
                "predict",
                "ata"
            ]
        );
    }

    #[test]
    fn nvme_response_checks_returned_range_and_relative_offset() {
        // SAFETY: This ABI struct contains only integer fields and byte arrays, all valid at zero.
        let mut out: StorageProtocolDataDescriptor = unsafe { std::mem::zeroed() };
        let size = size_of::<StorageProtocolDataDescriptor>() as u32;
        let header = std::mem::offset_of!(StorageProtocolDataDescriptor, data) as u32;
        out.version = header;
        out.size = header;
        out.protocol_specific.protocol_type = PROTOCOL_TYPE_NVME;
        out.protocol_specific.data_type = NVME_DATA_TYPE_LOG_PAGE;
        out.protocol_specific.protocol_data_offset =
            size_of::<StorageProtocolSpecificData>() as u32;
        out.protocol_specific.protocol_data_length = 512;
        assert!(parse_nvme_response(&out, size).is_none());
        out.data[3] = 100;
        assert!(parse_nvme_response(&out, size).is_some());
        for returned in [0, header - 1, size - 1, size + 1] {
            assert!(parse_nvme_response(&out, returned).is_none());
        }
        for offset in [0, 39, 41, u32::MAX] {
            out.protocol_specific.protocol_data_offset = offset;
            assert!(parse_nvme_response(&out, size).is_none());
        }
        out.protocol_specific.protocol_data_offset = 40;
        for length in [0, 511, 513, u32::MAX] {
            out.protocol_specific.protocol_data_length = length;
            assert!(parse_nvme_response(&out, size).is_none());
        }
    }

    #[test]
    fn ata_response_rejects_short_zero_and_driver_error_data() {
        // SAFETY: Packed ATA output contains only integer fields and byte arrays.
        let mut out: SendCmdOutParams = unsafe { std::mem::zeroed() };
        let size = size_of::<SendCmdOutParams>() as u32;
        out.c_buffer_size = 512;
        assert!(parse_ata_response(&out, size).is_none());
        out.b_buffer[0] = 1;
        out.b_buffer[2] = 0x09;
        assert!(parse_ata_response(&out, size).is_some());
        for returned in [0, size - 1, size + 1] {
            assert!(parse_ata_response(&out, returned).is_none());
        }
        out.c_buffer_size = 0;
        assert!(parse_ata_response(&out, size).is_none());
        out.c_buffer_size = 512;
        out.driver_status.b_driver_error = 1;
        assert!(parse_ata_response(&out, size).is_none());
        out.driver_status.b_driver_error = 0;
        out.driver_status.b_ide_error = 1;
        assert!(parse_ata_response(&out, size).is_none());
    }

    #[test]
    fn temperature_and_prediction_require_complete_responses() {
        // SAFETY: Both descriptors contain only integer fields and arrays valid at zero.
        let mut temp: StorageTemperatureDataDescriptor = unsafe { std::mem::zeroed() };
        let size = size_of::<StorageTemperatureDataDescriptor>() as u32;
        temp.version = size;
        temp.size = size;
        temp.info_count = 1;
        temp.temperature_info[0].temperature = 30;
        assert_eq!(parse_temperature_response(&temp, size), Some(30));
        assert_eq!(parse_temperature_response(&temp, size - 1), None);
        assert_eq!(parse_temperature_response(&temp, 0), None);
        temp.size = size + 1;
        assert_eq!(parse_temperature_response(&temp, size), None);
        temp.size = size;
        temp.info_count = 0;
        assert_eq!(parse_temperature_response(&temp, size), None);
        let prediction = StoragePredictFailure {
            predict_failure: 0,
            vendor_specific: [0; 512],
        };
        let size = size_of::<StoragePredictFailure>() as u32;
        assert_eq!(
            parse_predict_failure_response(&prediction, size),
            Some(false)
        );
        assert_eq!(parse_predict_failure_response(&prediction, size - 1), None);
        assert_eq!(parse_predict_failure_response(&prediction, 0), None);
    }

    #[test]
    fn parses_nvme_health_log_512_byte_buffer() {
        let mut buf = [0u8; 512];
        buf[0] = 0x00; // critical_warning
        // Composite temperature: 315 K -> 42 C
        let temp_k: u16 = 315;
        buf[1..3].copy_from_slice(&temp_k.to_le_bytes());
        buf[3] = 98; // available spare
        buf[4] = 10; // threshold
        buf[5] = 7; // percentage_used -> remaining life = 93%
        // Data units read: 1000 * 512,000 = 512,000,000 bytes
        buf[32..48].copy_from_slice(&1000u128.to_le_bytes());
        // Data units written: 2000 * 512,000 = 1,024,000,000 bytes
        buf[48..64].copy_from_slice(&2000u128.to_le_bytes());
        // Power cycles: 142
        buf[112..128].copy_from_slice(&142u128.to_le_bytes());
        // Power on hours: 2560
        buf[128..144].copy_from_slice(&2560u128.to_le_bytes());
        // Media errors: 2
        buf[160..176].copy_from_slice(&2u128.to_le_bytes());

        let parsed = parse_nvme_health_log(&buf);
        assert_eq!(parsed.critical_warning, 0);
        assert_eq!(parsed.temperature_celsius, Some(42));
        assert_eq!(parsed.remaining_life_percent, 93);
        assert_eq!(parsed.available_spare_percent, 98);
        assert_eq!(parsed.data_read_bytes, 512_000_000);
        assert_eq!(parsed.data_written_bytes, 1_024_000_000);
        assert_eq!(parsed.power_cycles, 142);
        assert_eq!(parsed.power_on_hours, 2560);
        assert_eq!(parsed.media_errors, 2);
    }

    #[test]
    fn intercepts_intel_rst_vmd_and_raid_controllers() {
        assert!(is_protected_raid_controller(
            BUS_TYPE_NVME,
            BUS_TYPE_NVME,
            "Samsung",
            "980 PRO",
            "iaStorVD"
        ));
        assert!(is_protected_raid_controller(
            BUS_TYPE_SATA,
            BUS_TYPE_SATA,
            "WDC",
            "WD10EZEX",
            "iaStorAC.sys"
        ));
        assert!(is_protected_raid_controller(
            BUS_TYPE_RAID,
            BUS_TYPE_RAID,
            "NVMe",
            "Array",
            ""
        ));
        assert!(is_protected_raid_controller(
            BUS_TYPE_SCSI,
            BUS_TYPE_SCSI,
            "Intel",
            "Optane VMD Volume",
            ""
        ));
        assert!(!is_protected_raid_controller(
            BUS_TYPE_NVME,
            BUS_TYPE_NVME,
            "Samsung",
            "SSD 990 PRO",
            "stornvme"
        ));
    }

    #[test]
    fn parses_ata_smart_and_physical_drive_index_gracefully() {
        assert_eq!(parse_physical_drive_index("0 C:"), Some(0));
        assert_eq!(parse_physical_drive_index("12 D: E:"), Some(12));
        assert_eq!(parse_physical_drive_index("_Total"), None);

        let mut ata = [0u8; 512];
        // Entry 0: Temperature (0xC2) = 38 C
        ata[2] = 0xC2;
        ata[2 + 5] = 38;
        // Entry 1: Power-On Hours (0x09) = 1234
        ata[14] = 0x09;
        ata[14 + 5..14 + 9].copy_from_slice(&1234u32.to_le_bytes());
        // Entry 2: SSD Life Left (0xE7) = 91%
        ata[26] = 0xE7;
        ata[26 + 3] = 91;

        let parsed = parse_ata_smart_attributes(&ata);
        assert_eq!(parsed.temperature_celsius, Some(38));
        assert_eq!(parsed.power_on_hours, Some(1234));
        assert_eq!(parsed.remaining_life_percent, Some(91));
    }
}
