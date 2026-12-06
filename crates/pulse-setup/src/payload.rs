use std::ffi::c_void;

include!(concat!(env!("OUT_DIR"), "/embedded_payload.rs"));

const COMPRESS_ALGORITHM_LZMS: u32 = 5;

#[link(name = "cabinet")]
unsafe extern "system" {
    fn CreateDecompressor(
        algorithm: u32,
        allocation_routines: *const c_void,
        decompressor_handle: *mut *mut c_void,
    ) -> i32;
    fn Decompress(
        decompressor_handle: *mut c_void,
        compressed_data: *const c_void,
        compressed_data_size: usize,
        uncompressed_buffer: *mut c_void,
        uncompressed_buffer_size: usize,
        uncompressed_data_size: *mut usize,
    ) -> i32;
    fn CloseDecompressor(decompressor_handle: *mut c_void) -> i32;
}

struct DecompressorGuard(*mut c_void);

impl Drop for DecompressorGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 is a valid decompressor handle returned by CreateDecompressor.
            unsafe {
                CloseDecompressor(self.0);
            }
        }
    }
}

pub fn decompress_lzms(compressed: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if compressed.is_empty() || expected_len == 0 {
        return Err("内嵌程序负载为空".to_string());
    }
    let mut handle: *mut c_void = std::ptr::null_mut();
    // SAFETY: handle receives the newly created LZMS decompressor handle.
    let ok = unsafe { CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut handle) };
    if ok == 0 || handle.is_null() {
        return Err("初始化 Windows LZMS 解压器失败".to_string());
    }
    let _guard = DecompressorGuard(handle);

    let mut out = vec![0u8; expected_len];
    let mut written = 0usize;
    // SAFETY: compressed and out are valid slices for their respective lengths.
    let ok = unsafe {
        Decompress(
            handle,
            compressed.as_ptr().cast(),
            compressed.len(),
            out.as_mut_ptr().cast(),
            out.len(),
            &mut written,
        )
    };
    if ok == 0 || written != expected_len {
        return Err(format!(
            "解压程序负载失败（期望 {expected_len} 字节，实际 {written} 字节）"
        ));
    }
    Ok(out)
}

pub fn decompress_pulse_exe() -> Result<Vec<u8>, String> {
    if !HAS_EMBEDDED_PULSE || PULSE_EXE_COMPRESSED.is_empty() {
        return Err("安装包未内嵌 pulse.exe，请先构建 Release 版主程序".to_string());
    }
    decompress_lzms(PULSE_EXE_COMPRESSED, PULSE_EXE_RAW_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "cabinet")]
    unsafe extern "system" {
        fn CreateCompressor(
            algorithm: u32,
            allocation_routines: *const c_void,
            compressor_handle: *mut *mut c_void,
        ) -> i32;
        fn Compress(
            compressor_handle: *mut c_void,
            uncompressed_data: *const c_void,
            uncompressed_data_size: usize,
            compressed_buffer: *mut c_void,
            compressed_buffer_size: usize,
            compressed_data_size: *mut usize,
        ) -> i32;
        fn CloseCompressor(compressor_handle: *mut c_void) -> i32;
    }

    struct CompressorGuard(*mut c_void);

    impl Drop for CompressorGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: self.0 is a valid compressor handle returned by CreateCompressor.
                unsafe {
                    CloseCompressor(self.0);
                }
            }
        }
    }

    fn compress_lzms_for_test(raw: &[u8]) -> Vec<u8> {
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: handle receives the newly created LZMS compressor handle.
        let ok =
            unsafe { CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut handle) };
        assert!(ok != 0 && !handle.is_null());
        let _guard = CompressorGuard(handle);

        let mut needed = 0usize;
        // SAFETY: Querying required buffer size with null output buffer.
        unsafe {
            Compress(
                handle,
                raw.as_ptr().cast(),
                raw.len(),
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        let mut out = vec![0u8; needed];
        let mut written = 0usize;
        // SAFETY: out has capacity `needed` bytes and raw is valid for `raw.len()` bytes.
        let ok = unsafe {
            Compress(
                handle,
                raw.as_ptr().cast(),
                raw.len(),
                out.as_mut_ptr().cast(),
                out.len(),
                &mut written,
            )
        };
        assert!(ok != 0);
        out.truncate(written);
        out
    }

    #[test]
    fn lzms_roundtrip_is_byte_identical() {
        let mut sample = Vec::with_capacity(128 * 1024);
        for i in 0u32..32_768 {
            sample.extend_from_slice(&i.wrapping_mul(2654435761).to_le_bytes());
        }
        let compressed = compress_lzms_for_test(&sample);
        let restored = decompress_lzms(&compressed, sample.len()).expect("decompress must succeed");
        assert_eq!(restored, sample);
    }

    #[test]
    fn embedded_payload_decompresses_when_present() {
        if HAS_EMBEDDED_PULSE {
            let restored = decompress_pulse_exe().expect("embedded payload must decompress");
            assert_eq!(restored.len(), PULSE_EXE_RAW_LEN);
            assert_eq!(&restored[..2], b"MZ");
        }
    }
}
