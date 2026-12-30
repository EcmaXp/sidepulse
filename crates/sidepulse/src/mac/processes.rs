use std::ffi::{c_int, c_void};
use std::mem::size_of;
use std::ptr;

use sidepulse_core::ProcessInfo;

const SHORT_INFO: c_int = 13;
const MAX_ANCESTORS: usize = 10;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ShortInfo {
    pid: u32,
    ppid: u32,
    pgid: u32,
    status: u32,
    comm: [u8; 16],
    rest: [u32; 8],
}

const _: () = assert!(size_of::<ShortInfo>() == 64);

fn text_until_nul(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0);
    String::from_utf8_lossy(&bytes[..end.unwrap_or(bytes.len())]).into_owned()
}

fn short_info(pid: u32) -> Option<ShortInfo> {
    let mut info = ShortInfo::default();
    let size = c_int::try_from(size_of::<ShortInfo>()).ok()?;
    let count = unsafe {
        libc::proc_pidinfo(
            c_int::try_from(pid).ok()?,
            SHORT_INFO,
            0,
            (&raw mut info).cast::<c_void>(),
            size,
        )
    };
    (count == size).then_some(info)
}

fn argument_data(pid: u32) -> Option<Vec<u8>> {
    let mut name = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        c_int::try_from(pid).ok()?,
    ];
    let mut size: usize = 0;
    let mut data: Vec<u8> = Vec::new();
    for _ in 0..2 {
        let target = if data.is_empty() {
            ptr::null_mut()
        } else {
            data.as_mut_ptr()
        };
        let error = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                3,
                target.cast::<c_void>(),
                &raw mut size,
                ptr::null_mut(),
                0,
            )
        };
        if error != 0 || size == 0 {
            return None;
        }
        if data.is_empty() {
            data = vec![0_u8; size];
        }
    }
    data.truncate(size);
    Some(data)
}

fn parsed_arguments(data: &[u8]) -> Option<Vec<String>> {
    let (count, rest) = data.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path_end = rest.iter().position(|byte| *byte == 0)?;
    let start = rest[path_end..].iter().position(|byte| *byte != 0)?;
    let arguments = rest[path_end + start..].split(|byte| *byte == 0);
    Some(arguments.take(count).map(text_until_nul).collect())
}

fn process_info(pid: u32) -> Option<ProcessInfo> {
    let info = short_info(pid)?;
    let arguments = argument_data(pid)
        .and_then(|data| parsed_arguments(&data))
        .filter(|arguments| !arguments.is_empty())
        .unwrap_or_else(|| vec![text_until_nul(&info.comm)]);
    Some(ProcessInfo {
        pid,
        ppid: Some(info.ppid),
        comm: arguments[0].clone(),
        command: arguments.join(" "),
    })
}

pub fn ancestry_of_this_process() -> Vec<ProcessInfo> {
    let mut found: Vec<ProcessInfo> = Vec::new();
    let mut next = std::os::unix::process::parent_id();
    while next > 1 && found.len() < MAX_ANCESTORS && found.iter().all(|info| info.pid != next) {
        let Some(info) = process_info(next) else {
            break;
        };
        next = info.ppid.unwrap_or(0);
        found.push(info);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_split_at_their_ends_and_the_environment_is_left_out() {
        let mut data = 2_i32.to_ne_bytes().to_vec();
        data.extend(b"/bin/tool\0\0\0\0/opt/my tool\0--flag\0SECRET=1\0");
        let arguments = parsed_arguments(&data).unwrap();
        assert_eq!(arguments, ["/opt/my tool", "--flag"]);
        assert!(parsed_arguments(&data[..3]).is_none());
        assert!(parsed_arguments(b"\x01\0\0\0/bin/tool").is_none());
    }

    #[test]
    fn the_parent_of_a_test_is_the_test_runner_or_a_shell() {
        let ancestry = ancestry_of_this_process();
        assert_eq!(ancestry[0].pid, std::os::unix::process::parent_id());
        assert!(!ancestry[0].comm.is_empty());
        assert!(!ancestry.iter().any(|info| info.pid <= 1));
    }
}
