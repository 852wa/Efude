// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Hakoniwa
//! Hands files to an Efude window that is already open, over a named pipe.
//!
//! Every running Efude listens on the same pipe name, so whichever is free
//! answers and no window has to take over when another closes. The pipe's
//! default security lets only the same user (and administrators) write.
#![allow(unsafe_code)]

use efude_ui::FileSender;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, ReleaseMutex, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows::core::{HSTRING, w};

const ACCEPTED: u8 = 1;
/// More than Explorer can pass on a command line.
const MAX_MESSAGE: usize = 1 << 20;

/// The pipe of this sign-in session: pipe names are shared by all users.
pub fn pipe_name() -> String {
    let mut session = 0;
    unsafe {
        let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
    }
    format!(r"\\.\pipe\Efude-open-files-{session}")
}

/// Held while a launch looks for a running Efude or starts listening, so
/// several files opened at once end up in one window.
pub struct StartupLock(HANDLE);

impl StartupLock {
    pub fn acquire() -> Option<Self> {
        unsafe {
            let mutex = CreateMutexW(None, false, w!("Local\\Efude-startup")).ok()?;
            let wait = WaitForSingleObject(mutex, 5000);
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                Some(Self(mutex))
            } else {
                let _ = CloseHandle(mutex);
                None
            }
        }
    }
}

impl Drop for StartupLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Gives `paths` to a running Efude. False when there is none (or it is
/// closing, or runs with other rights), so this launch opens them itself.
pub fn hand_over(pipe: &str, paths: &[PathBuf]) -> bool {
    let give_up = Instant::now() + Duration::from_secs(2);
    let mut stream = loop {
        match File::options().read(true).write(true).open(pipe) {
            Ok(stream) => break stream,
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    && Instant::now() < give_up =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return false,
        }
    };
    // Windows lets only the program the user just started come to the
    // front; pass that right on to the window that will show the files.
    unsafe {
        let mut server = 0;
        if GetNamedPipeServerProcessId(HANDLE(stream.as_raw_handle()), &mut server).is_ok() {
            let _ = AllowSetForegroundWindow(server);
        }
    }
    let message = encode(paths);
    let mut answer = [0];
    stream
        .write_all(&(message.len() as u32).to_le_bytes())
        .and_then(|()| stream.write_all(&message))
        .and_then(|()| stream.read_exact(&mut answer))
        .is_ok()
        && answer[0] == ACCEPTED
}

/// Starts answering other launches. The pipe exists once this returns.
pub fn listen(pipe: &str, files: FileSender) -> io::Result<()> {
    let name = HSTRING::from(pipe);
    let mut next = create_pipe(&name)?;
    std::thread::Builder::new()
        .name("efude-open-files".into())
        .spawn(move || {
            loop {
                let connected = wait_for_client(&next);
                // The next pipe exists before this one closes, so other
                // launches always find one.
                let Ok(replacement) = create_pipe(&name) else {
                    return;
                };
                let client = std::mem::replace(&mut next, replacement);
                if connected.is_ok() {
                    let _ = answer(client, &files);
                }
            }
        })?;
    Ok(())
}

fn create_pipe(name: &HSTRING) -> io::Result<File> {
    unsafe {
        let handle = CreateNamedPipeW(
            name,
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            4096,
            4096,
            0,
            None,
        );
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle.0))
    }
}

fn wait_for_client(pipe: &File) -> io::Result<()> {
    match unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) } {
        Ok(()) => Ok(()),
        // It connected before the wait began.
        Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn answer(mut client: File, files: &FileSender) -> io::Result<()> {
    let mut length = [0; 4];
    client.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0; length];
    client.read_exact(&mut message)?;
    if files.send(decode(&message)) {
        client.write_all(&[ACCEPTED])?;
        // Closing a pipe drops what the other side has not read yet.
        client.sync_all()?;
    }
    Ok(())
}

/// Paths as UTF-16 (exactly as Windows stores them), separated by zeros.
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    paths
        .iter()
        .map(|path| path.as_os_str().encode_wide().collect::<Vec<u16>>())
        .collect::<Vec<_>>()
        .join(&0)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn decode(message: &[u8]) -> Vec<PathBuf> {
    let units: Vec<u16> = message
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    units
        .split(|&unit| unit == 0)
        .map(OsString::from_wide)
        .filter(|path| path.as_os_str() != OsStr::new(""))
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pipe(name: &str) -> String {
        format!(r"\\.\pipe\Efude-test-{name}-{}", std::process::id())
    }

    #[test]
    fn paths_survive_the_trip() {
        let paths = vec![
            PathBuf::from(r"C:\絵\ラフ 1.efude"),
            PathBuf::from(r"D:\b.psd"),
        ];
        assert_eq!(decode(&encode(&paths)), paths);
        assert!(decode(&encode(&[])).is_empty());
    }

    #[test]
    fn nothing_running_means_open_it_here() {
        assert!(!hand_over(&test_pipe("none"), &[PathBuf::from("a.efude")]));
    }

    #[test]
    fn a_closing_app_refuses_files() {
        let pipe = test_pipe("closing");
        let (sender, receiver) = efude_ui::file_channel();
        listen(&pipe, sender).unwrap();
        assert!(hand_over(&pipe, &[PathBuf::from("a.efude")]));
        drop(receiver);
        assert!(!hand_over(&pipe, &[PathBuf::from("b.efude")]));
    }

    #[test]
    fn many_launches_at_once_are_all_answered() {
        let pipe = test_pipe("many");
        let (sender, _receiver) = efude_ui::file_channel();
        listen(&pipe, sender).unwrap();
        let launches: Vec<_> = (0..12)
            .map(|n| {
                let pipe = pipe.clone();
                std::thread::spawn(move || hand_over(&pipe, &[PathBuf::from(format!("{n}.efude"))]))
            })
            .collect();
        assert!(launches.into_iter().all(|launch| launch.join().unwrap()));
    }
}
