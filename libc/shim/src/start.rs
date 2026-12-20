//! The program's start. std's entry (`_start`) calls `main`; the link renames that call to `__wrap_main` (`--wrap=main`), which builds `argv` and `environ`
//! from the start-up block, calls the C program's `main` (`__real_main`) and ends with the C library's `exit` (`atexit` handlers, stdio flushed).
use std::ffi::{c_char, c_int};

unsafe extern "C" {
    fn __real_main(argc: c_int, argv: *mut *mut c_char, envp: *mut *mut c_char) -> c_int;
    fn exit(code: c_int) -> !;
    static mut environ: *mut *mut c_char;
}

fn c_array(items: Vec<*mut c_char>) -> *mut *mut c_char {
    let mut v = items;
    v.push(std::ptr::null_mut());
    Box::leak(v.into_boxed_slice()).as_mut_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn __wrap_main(_argc: c_int, _argv: *const *const c_char) -> c_int {
    let args: Vec<*mut c_char> = std::env::args_os().map(|a| super::leak_c(a.as_encoded_bytes())).collect();
    let argc = args.len() as c_int;
    let argv = c_array(args);
    let env: Vec<*mut c_char> = std::env::vars_os()
        .map(|(k, v)| {
            let mut s = k.as_encoded_bytes().to_vec();
            s.push(b'=');
            s.extend_from_slice(v.as_encoded_bytes());
            super::leak_c(&s)
        })
        .collect();
    let envp = c_array(env);
    unsafe {
        environ = envp;
        exit(__real_main(argc, argv, envp))
    }
}
