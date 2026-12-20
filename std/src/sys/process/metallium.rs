//! MetalliumOS: starting programs. The image is read from a file (`PATH`, else `/system/bin` and `/data/bin`), loaded
//! into a new task by the loader (`sys::pal::loader`, the kernel repository's) and started with the command line and
//! environment in its argument block. The child gets this program's standard streams (its slot 7) unless they are
//! redirected: then this program serves them (`sys::pal::hub`). It needs the right to start programs (slot 6) and,
//! for redirected streams, to make endpoints (slot 5); a child with file access is confined as this program is.
use super::env::{CommandEnv, CommandEnvs, CommandResolvedEnvs};
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::sync::Arc;
use crate::sys::fs::File;
use crate::sys::pal::hub::{Chan, Hub, Sink, Source};
use crate::sys::pal::{abi, loader, vfs};
use crate::sys::pipe::Pipe;
use crate::{fmt, io};

const SPAWN_SLOT: u64 = 6;
const FACTORY_SLOT: u64 = 5;
const STDIO_SLOT: u8 = 7;
const NONE: u8 = 0xFF;
const EP_CREATE: u64 = 27;
const CAP_GRANT: u64 = 5;
const CAP_REVOKE: u64 = 6;
const WAIT: u64 = 25;
const KILL: u64 = 26;
const SYSINFO: u64 = 21;
const V_SCOPE: u64 = 62;
const E_PERM: i64 = -1;
const E_BADCAP: i64 = -2;
const E_INVAL: i64 = -5;

/// Exit codes the kernel and the runtime give a program that did not end by itself.
const EXIT_FAULTED: u64 = u64::MAX;
const EXIT_KILLED: u64 = u64::MAX - 1;
const EXIT_ABORTED: u64 = u64::MAX - 2;

////////////////////////////////////////////////////////////////////////////////
// Command
////////////////////////////////////////////////////////////////////////////////

/// What `std::os::metallium::process::CommandExt` sets: what the child may hold.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Heap pages (0: the kernel's default, 256).
    pub heap_pages: u32,
    /// Pages it may hand down to programs of its own (out of this program's).
    pub budget_pages: u32,
    /// Threads besides itself.
    pub threads: u8,
    /// Scheduling class: 0 interactive, 1 background, 2 heavy.
    pub class: u32,
    /// The numeric argument it starts with (`std::os::metallium::start_arg`).
    pub start_arg: u64,
    /// File access (if this program may hand it out).
    pub files: bool,
    /// Network access (if this program may hand it out).
    pub network: bool,
    /// (my slot, its slot, rights mask)
    pub give: Vec<(u8, u8, u16)>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { heap_pages: 0, budget_pages: 0, threads: 0, class: 0, start_arg: 0, files: true, network: false, give: Vec::new() }
    }
}

pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: CommandEnv,
    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
    pub(crate) limits: Limits,
}

#[derive(Debug)]
pub enum Stdio {
    Inherit,
    Null,
    MakePipe,
    ParentStdout,
    ParentStderr,
    File(File),
    Pipe(Pipe),
}

impl Stdio {
    /// A copy of a variant that holds nothing (the others are given away when the child starts).
    fn plain(&self) -> Option<Stdio> {
        Some(match self {
            Stdio::Inherit => Stdio::Inherit,
            Stdio::Null => Stdio::Null,
            Stdio::MakePipe => Stdio::MakePipe,
            Stdio::ParentStdout => Stdio::ParentStdout,
            Stdio::ParentStderr => Stdio::ParentStderr,
            Stdio::File(_) | Stdio::Pipe(_) => return None,
        })
    }
}

/// The setting for one stream: a plain one stays for the next start; a file or a pipe goes to this child.
fn stream(slot: &mut Option<Stdio>, fallback: &Stdio) -> Stdio {
    match slot.as_ref().map(|s| s.plain()) {
        Some(Some(p)) => p,
        Some(None) => slot.take().unwrap(),
        None => fallback.plain().unwrap_or(Stdio::Inherit),
    }
}

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

impl Command {
    pub fn new(program: &OsStr) -> Command {
        Command {
            program: program.to_owned(),
            args: vec![program.to_owned()],
            env: Default::default(),
            cwd: None,
            stdin: None,
            stdout: None,
            stderr: None,
            limits: Limits::default(),
        }
    }

    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }

    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }

    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }

    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }

    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }

    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }

    pub fn get_program(&self) -> &OsStr {
        &self.program
    }

    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }

    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }

    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }

    pub fn get_resolved_envs(&self) -> CommandResolvedEnvs {
        CommandResolvedEnvs::new(self.env.capture())
    }

    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    /// The program's image: a path names the file; a bare name is looked for in the child's `PATH`.
    fn image(&self, env: &crate::collections::BTreeMap<EnvKey, OsString>) -> io::Result<Vec<u8>> {
        let name = self.program.as_encoded_bytes();
        if name.is_empty() {
            return Err(io::const_error!(io::ErrorKind::NotFound, "no program name"));
        }
        if name.contains(&b'/') {
            return crate::fs::read(Path::new(&self.program));
        }
        let path = env.get(OsStr::new("PATH")).map(|p| p.as_encoded_bytes().to_vec()).unwrap_or_else(|| b"/system/bin:/data/bin".to_vec());
        let mut last = io::const_error!(io::ErrorKind::NotFound, "program not found");
        for dir in path.split(|&b| b == b':').filter(|d| !d.is_empty()) {
            let mut p = dir.to_vec();
            p.push(b'/');
            p.extend_from_slice(name);
            // SAFETY: bytes of two `OsStr`s and a '/' (an `OsStr` here holds any bytes).
            let p = unsafe { OsString::from_encoded_bytes_unchecked(p) };
            match crate::fs::read(Path::new(&p)) {
                Ok(img) => return Ok(img),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The argument block: the command line, an empty string, the environment (`KEY=VALUE`), NUL-separated.
    fn argument_block(&self, env: &crate::collections::BTreeMap<EnvKey, OsString>) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        for a in &self.args {
            let a = a.as_encoded_bytes();
            if a.is_empty() {
                return Err(invalid("an empty argument cannot be passed on MetalliumOS"));
            }
            if a.contains(&0) {
                return Err(invalid("an argument contains a NUL byte"));
            }
            v.extend_from_slice(a);
            v.push(0);
        }
        v.push(0);
        for (k, val) in env {
            let (k, val) = (k.as_encoded_bytes(), val.as_encoded_bytes());
            if k.is_empty() || k.contains(&b'=') || k.contains(&0) || val.contains(&0) {
                return Err(invalid("an environment variable cannot be passed"));
            }
            v.extend_from_slice(k);
            v.push(b'=');
            v.extend_from_slice(val);
            v.push(0);
        }
        if v.len() > 1024 {
            return Err(io::const_error!(io::ErrorKind::ArgumentListTooLong, "arguments and environment over 1024 bytes"));
        }
        Ok(v)
    }

    fn request(&self, files: bool, net: bool, console: Option<u8>, block: &[u8]) -> [u8; loader::REQ_SIZE] {
        let l = &self.limits;
        let mut b = [0u8; loader::REQ_SIZE];
        let flags = (files as u32) | (net as u32) << 1 | 4 /* the kernel places the child's mappings */ | (l.threads.min(15) as u32) << 8;
        b[4..8].copy_from_slice(&flags.to_le_bytes());
        b[8..12].copy_from_slice(&l.budget_pages.to_le_bytes());
        b[24..28].copy_from_slice(&l.class.to_le_bytes());
        b[28..32].copy_from_slice(&l.heap_pages.to_le_bytes());
        b[32..40].copy_from_slice(&l.start_arg.to_le_bytes());
        b[40..48].copy_from_slice(&(block.as_ptr().expose_provenance() as u64).to_le_bytes());
        b[48..56].copy_from_slice(&(block.len() as u64).to_le_bytes());
        for i in 0..8 {
            b[64 + 4 * i] = NONE;
        }
        for &(mine, theirs, mask) in &l.give {
            if theirs < 8 {
                let o = 64 + 4 * theirs as usize;
                b[o] = mine;
                b[o + 2..o + 4].copy_from_slice(&mask.to_le_bytes());
            }
        }
        if let Some(c) = console {
            // send, and the right to pass it on (the child may start programs that share the streams)
            let o = 64 + 4 * STDIO_SLOT as usize;
            b[o] = c;
            b[o + 2..o + 4].copy_from_slice(&0b101u16.to_le_bytes());
        }
        b
    }

    pub fn spawn(&mut self, default: Stdio, needs_stdin: bool) -> io::Result<(Process, StdioPipes)> {
        let stdin = stream(&mut self.stdin, if needs_stdin { &default } else { &Stdio::Null });
        let stdout = stream(&mut self.stdout, &default);
        let stderr = stream(&mut self.stderr, &default);
        if self.limits.give.iter().any(|&(_, t, _)| t >= 32 || (8..=11).contains(&t) || t == 15 || t == STDIO_SLOT) {
            return Err(invalid("that capability slot of the child cannot be given"));
        }

        let mut env = self.env.capture();
        // the child starts in this program's working directory, or the one asked for
        let pwd = match &self.cwd {
            Some(d) => {
                let abs = vfs::resolve(Path::new(d))?;
                let (_, kind) = vfs::session()?.with_path(&abs, vfs::STAT, 0)?;
                if kind != vfs::KIND_DIR {
                    return Err(io::const_error!(io::ErrorKind::NotADirectory, "the working directory asked for is not a directory"));
                }
                Some(abs)
            }
            None if !self.env.iter().any(|(k, _)| k == OsStr::new("PWD")) => Some(vfs::cwd()),
            None => None,
        };
        if let Some(p) = pwd {
            // SAFETY: an absolute path `vfs` made from UTF-8.
            env.insert(OsString::from("PWD"), unsafe { OsString::from_encoded_bytes_unchecked(p) });
        }
        // a pipe given as a stream must be the right end of it
        let wrong = |s: &Stdio, writer: bool| matches!(s, Stdio::Pipe(p) if p.writer != writer);
        if wrong(&stdin, false) || wrong(&stdout, true) || wrong(&stderr, true) {
            return Err(invalid("a child reads the reading end of a pipe and writes the writing end"));
        }
        let image = self.image(&env)?;
        let block = self.argument_block(&env)?;

        // redirected streams: an endpoint this program serves
        let inherit = matches!(stdin, Stdio::Inherit)
            && matches!(stdout, Stdio::Inherit | Stdio::ParentStdout)
            && matches!(stderr, Stdio::Inherit | Stdio::ParentStderr);
        let mut pipes = StdioPipes { stdin: None, stdout: None, stderr: None };
        let hub = if inherit {
            None
        } else {
            let ep = abi::svc(EP_CREATE, FACTORY_SLOT, 0, 0, 0, 0)[0] as i64;
            if ep < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "redirecting a child's streams needs an endpoint, and this program may not make one",
                ));
            }
            let hub = Hub::new(ep as u64);
            let inp = match stdin {
                Stdio::Inherit => Source::ParentIn,
                Stdio::Null | Stdio::ParentStdout | Stdio::ParentStderr => Source::Eof,
                Stdio::File(f) => Source::File(f),
                Stdio::MakePipe => {
                    let c = Chan::new();
                    c.add_reader();
                    c.set_consumer(&hub);
                    pipes.stdin = Some(Pipe::writer(c.clone()));
                    Source::Chan(c)
                }
                Stdio::Pipe(p) => {
                    let c = p.chan.clone();
                    c.add_reader();
                    c.set_consumer(&hub);
                    drop(p);
                    Source::Chan(c)
                }
            };
            let mut sink = |s: Stdio, own: Sink, slot: &mut Option<Pipe>| match s {
                Stdio::Inherit => own,
                Stdio::Null => Sink::Discard,
                Stdio::ParentStdout => Sink::ParentOut,
                Stdio::ParentStderr => Sink::ParentErr,
                Stdio::File(f) => Sink::File(f),
                Stdio::MakePipe => {
                    let c = Chan::new();
                    c.add_writer();
                    c.set_feeder(&hub);
                    *slot = Some(Pipe::reader(c.clone()));
                    Sink::Chan(c)
                }
                Stdio::Pipe(p) => {
                    let c = p.chan.clone();
                    c.add_writer();
                    c.set_feeder(&hub);
                    drop(p);
                    Sink::Chan(c)
                }
            };
            let out = sink(stdout, Sink::ParentOut, &mut pipes.stdout);
            let err = sink(stderr, Sink::ParentErr, &mut pipes.stderr);
            hub.set_streams(inp, out, err);
            Some(hub)
        };
        let console: Option<u8> = match &hub {
            Some(h) => Some(h.ep_slot() as u8),
            None if crate::sys::stdio::has_endpoint() => Some(STDIO_SLOT),
            None => None,
        };

        // what the child asks for, then less if this program may not hand it out
        let l = &self.limits;
        let mut tries: Vec<(bool, bool, Option<u8>)> = Vec::new();
        for (f, n) in [(l.files, l.network), (l.files, false), (false, false)] {
            for c in [console, if hub.is_none() { None } else { console }] {
                if !tries.contains(&(f, n, c)) {
                    tries.push((f, n, c));
                }
            }
        }
        let mut last = E_PERM;
        for (files, net, console) in tries {
            let mut rq = self.request(files, net, console, &block);
            let late: Vec<(u8, u8, u16)> = l.give.iter().copied().filter(|&(_, t, _)| t >= 8).collect();
            let mut grant_err = None;
            let tid = {
            let mut before_start = |tid: u64| -> i64 {
                // a child with file access is confined to this program's own `/data` (a confined program never hands out
                // more than it has); then the capabilities for slots past the request's eight, before it runs
                if files {
                    match vfs::session().and_then(|s| s.with_path(b"/data", V_SCOPE, tid)) {
                        Ok(_) => {}
                        Err(_) => return E_INVAL,
                    }
                }
                for &(mine, theirs, mask) in &late {
                    let r = abi::svc(CAP_GRANT, mine as u64, tid, mask as u64, theirs as u64 + 1, 0)[0] as i64;
                    if r < 0 {
                        grant_err = Some(r);
                        return r;
                    }
                }
                0
            };
            let sys: loader::Syscall = |i, a1, a2, a3, a4| abi::svc(i, a1, a2, a3, a4, 0)[0];
            loader::spawn_with(sys, SPAWN_SLOT, &mut rq, &image, &mut before_start)
            };
            if let Some(e) = grant_err {
                return Err(vfs::kernel_error(e as u64));
            }
            if tid > 0 {
                if let Some(h) = &hub {
                    h.set_child(tid as u64);
                }
                return Ok((Process { tid: tid as u64, hub, status: None }, pipes));
            }
            last = tid;
            match tid {
                E_PERM if files || net => continue, // may not hand out file or network access: try with less
                E_BADCAP if console == Some(STDIO_SLOT) => {
                    crate::sys::stdio::no_endpoint(); // (slot 7 is empty: this program writes to the kernel console)
                    continue;
                }
                _ => break,
            }
        }
        Err(match last {
            E_INVAL => io::const_error!(io::ErrorKind::InvalidData, "not a program this system can start"),
            E_PERM | E_BADCAP => io::const_error!(io::ErrorKind::PermissionDenied, "this program may not start programs"),
            e => vfs::kernel_error(e as u64),
        })
    }
}

pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut process, mut pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match (pipes.stdout.take(), pipes.stderr.take()) {
        (None, None) => {}
        (Some(out), None) => {
            out.read_to_end(&mut stdout)?;
        }
        (None, Some(err)) => {
            err.read_to_end(&mut stderr)?;
        }
        (Some(out), Some(err)) => read_output(out, &mut stdout, err, &mut stderr)?,
    }
    let status = process.wait()?;
    Ok((status, stdout, stderr))
}

impl From<Pipe> for Stdio {
    fn from(pipe: Pipe) -> Stdio {
        Stdio::Pipe(pipe)
    }
}

impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::ParentStdout
    }
}

impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::ParentStderr
    }
}

impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::File(file)
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            let mut d = f.debug_struct("Command");
            d.field("program", &self.program).field("args", &self.args);
            if !self.env.is_unchanged() {
                d.field("env", &self.env);
            }
            if self.cwd.is_some() {
                d.field("cwd", &self.cwd);
            }
            d.field("limits", &self.limits);
            d.finish()
        } else {
            if let Some(ref cwd) = self.cwd {
                write!(f, "cd {cwd:?} && ")?;
            }
            for (key, value) in self.get_envs() {
                if let Some(value) = value {
                    write!(f, "{}={value:?} ", key.to_string_lossy())?;
                }
            }
            write!(f, "{:?}", self.args[0])?;
            for arg in &self.args[1..] {
                write!(f, " {arg:?}")?;
            }
            Ok(())
        }
    }
}

////////////////////////////////////////////////////////////////////////////////
// Exit statuses
////////////////////////////////////////////////////////////////////////////////

/// The child's exit code as the kernel reports it (any 64-bit value; the top three mean it faulted, was killed or aborted).
#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
pub struct ExitStatus(u64);

impl ExitStatus {
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if self.0 == 0 { Ok(()) } else { Err(ExitStatusError(*self)) }
    }

    /// The code the program ended with; `None` if it faulted, was killed or aborted (panicked).
    pub fn code(&self) -> Option<i32> {
        (self.0 < EXIT_ABORTED).then_some(self.0 as u32 as i32)
    }

    pub fn raw(&self) -> u64 {
        self.0
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            EXIT_FAULTED => write!(f, "faulted"),
            EXIT_KILLED => write!(f, "killed"),
            EXIT_ABORTED => write!(f, "aborted"),
            c => write!(f, "exit code: {}", c as u32 as i32),
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(ExitStatus);

impl Into<ExitStatus> for ExitStatusError {
    fn into(self) -> ExitStatus {
        self.0
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.0.code().and_then(NonZero::new)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitCode(i32);

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);

    pub fn as_i32(&self) -> i32 {
        self.0
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code as i32)
    }
}

////////////////////////////////////////////////////////////////////////////////
// Processes
////////////////////////////////////////////////////////////////////////////////

pub struct Process {
    tid: u64,
    /// The server of the child's redirected streams (none if it has this program's).
    hub: Option<Arc<Hub>>,
    status: Option<ExitStatus>,
}

impl Process {
    pub fn id(&self) -> u32 {
        self.tid as u32
    }

    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() || self.hub.as_ref().is_some_and(|h| h.status().is_some()) {
            return Ok(()); // (already ended and collected)
        }
        match abi::svc(KILL, self.tid, 0, 0, 0, 0)[0] as i64 {
            0 => Ok(()),
            e => Err(vfs::kernel_error(e as u64)),
        }
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(s) = self.status {
            return Ok(s);
        }
        let code = match &self.hub {
            // the child's streams are served while it runs, until it ends (the hub collects it)
            Some(h) => loop {
                if h.check_exit() {
                    break h.status().unwrap();
                }
                h.pump();
            },
            None => match abi::svc(WAIT, self.tid, 0, 0, 0, 0)[0] as i64 {
                E_INVAL => return Err(invalid("not a running child of this program")),
                c => c as u64,
            },
        };
        self.status = Some(ExitStatus(code));
        Ok(ExitStatus(code))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(s) = self.status {
            return Ok(Some(s));
        }
        let code = match &self.hub {
            Some(h) => {
                h.step();
                if !h.check_exit() {
                    return Ok(None);
                }
                h.status().unwrap()
            }
            None => match abi::svc(WAIT, self.tid, 1, 0, 0, 0)[0] as i64 {
                abi::E_AGAIN => return Ok(None),
                E_INVAL => return Err(invalid("not a running child of this program")),
                c => c as u64,
            },
        };
        self.status = Some(ExitStatus(code));
        Ok(Some(ExitStatus(code)))
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;
    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }
    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

pub type ChildPipe = Pipe;

/// Both of a child's output pipes to their ends, served together (neither can block the other).
pub fn read_output(out: ChildPipe, stdout: &mut Vec<u8>, err: ChildPipe, stderr: &mut Vec<u8>) -> io::Result<()> {
    let mut buf = [0u8; 4096];
    let (mut out_done, mut err_done) = (false, false);
    while !(out_done && err_done) {
        let seen = out.chan.version();
        let mut moved = false;
        for (pipe, dst, done) in [(&out, &mut *stdout, &mut out_done), (&err, &mut *stderr, &mut err_done)] {
            if *done {
                continue;
            }
            match pipe.chan.try_read(&mut buf) {
                Some(0) => *done = true,
                Some(n) => {
                    dst.extend_from_slice(&buf[..n]);
                    moved = true;
                }
                None => {}
            }
        }
        if !moved && !(out_done && err_done) {
            (if out_done { &err } else { &out }).chan.wait_change(seen);
        }
    }
    Ok(())
}

pub fn getpid() -> u32 {
    abi::svc(SYSINFO, 8, 0, 0, 0, 0)[1] as u32
}

#[allow(dead_code)]
fn revoke(slot: u64) {
    abi::svc(CAP_REVOKE, slot, 1, 0, 0, 0);
}
