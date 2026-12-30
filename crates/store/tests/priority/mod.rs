// On Linux this affects just the calling test thread and the workers it starts.
pub fn background() {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn nice(increment: std::ffi::c_int) -> std::ffi::c_int;
        }
        // SAFETY: nice takes an integer and has no pointer or lifetime requirements.
        unsafe { nice(19) };
    }
}
