use std::mem;

pub fn terminal_columns() -> Option<usize> {
    let mut size: libc::winsize = unsafe { mem::zeroed() };
    let result = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &raw mut size) };
    (result == 0 && size.ws_col > 0).then_some(usize::from(size.ws_col))
}
