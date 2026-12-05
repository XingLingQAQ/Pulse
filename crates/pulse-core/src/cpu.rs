use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::{PCWSTR, w};

use crate::decode_utf16_nul;

pub(super) fn read_info() -> (String, u32) {
    read_from_registry(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"))
}

fn read_from_registry(subkey: PCWSTR) -> (String, u32) {
    let name = read_name(subkey).unwrap_or_else(|| "CPU".to_owned());
    let mut mhz = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: subkey is static UTF-16; mhz provides size bytes of writable storage.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("~MHz"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut mhz as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (name, if status.is_ok() { mhz } else { 0 })
}

fn read_name(subkey: PCWSTR) -> Option<String> {
    let mut size = 0;
    // SAFETY: subkey is static UTF-16; only the required byte count is requested.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let mut buffer = vec![0u16; (size as usize).div_ceil(size_of::<u16>())];
    // SAFETY: buffer has at least size writable bytes; value type is restricted to REG_SZ.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let name = decode_utf16_nul(&buffer).trim().to_owned();
    if name.is_empty() { None } else { Some(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_registry_key_uses_cpu_defaults() {
        assert_eq!(
            read_from_registry(w!(
                "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\PulseMissingCpu"
            )),
            ("CPU".to_owned(), 0)
        );
    }
}
