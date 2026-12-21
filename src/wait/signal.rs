use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

pub(super) struct Signal {
    queue: OwnedFd,
    #[cfg(target_os = "macos")]
    _files: [std::fs::File; 2],
}

fn owned(fd: libc::c_int) -> Option<OwnedFd> {
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

impl Signal {
    #[cfg(target_os = "macos")]
    pub(super) fn arm(folder: &Path) -> Option<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let queue = owned(unsafe { libc::kqueue() })?;
        if unsafe { libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return None;
        }
        let open = |file: &str| {
            std::fs::OpenOptions::new().read(true).custom_flags(libc::O_EVTONLY).open(folder.join(file)).ok()
        };
        let files = [open("market.needs")?, open("market.deals")?];
        let changes = files.each_ref().map(|file| libc::kevent {
            ident: file.as_raw_fd() as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE | libc::NOTE_RENAME | libc::NOTE_DELETE | libc::NOTE_REVOKE | libc::NOTE_ATTRIB,
            data: 0,
            udata: std::ptr::null_mut(),
        });
        if unsafe { libc::kevent(queue.as_raw_fd(), changes.as_ptr(), 2, std::ptr::null_mut(), 0, std::ptr::null()) }
            < 0
        {
            return None;
        }
        Some(Self { queue, _files: files })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn arm(folder: &Path) -> Option<Self> {
        use std::os::unix::ffi::OsStrExt;
        let queue = owned(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        let mask = libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
        for file in ["market.needs", "market.deals"] {
            let name = std::ffi::CString::new(folder.join(file).as_os_str().as_bytes()).ok()?;
            if unsafe { libc::inotify_add_watch(queue.as_raw_fd(), name.as_ptr(), mask) } < 0 {
                return None;
            }
        }
        Some(Self { queue })
    }

    pub(super) fn wait(&self, pause: Duration) -> Option<bool> {
        let mut fd = libc::pollfd { fd: self.queue.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ms = pause.as_nanos().div_ceil(1_000_000).min(250) as i32;
        match unsafe { libc::poll(&mut fd, 1, ms) } {
            0 => Some(false),
            1 if fd.revents == libc::POLLIN => Some(true),
            _ => None,
        }
    }
}

#[test]
fn watches_both_files_through_append_and_replacement() {
    use std::io::Write;
    let folder = std::env::temp_dir().join(format!("wtn-signals-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let needs = folder.join("market.needs");
    let deals = folder.join("market.deals");
    std::fs::write(&needs, "").unwrap();
    assert!(Signal::arm(&folder).is_none());
    std::fs::write(&deals, "").unwrap();
    for file in [needs, deals] {
        let queue = Signal::arm(&folder).unwrap();
        assert_eq!(queue.wait(Duration::from_millis(5)), Some(false));
        std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"next\n").unwrap();
        assert_eq!(queue.wait(Duration::from_millis(200)), Some(true));
        let replacement = folder.join("replacement");
        std::fs::write(&replacement, "other").unwrap();
        let next = Signal::arm(&folder).unwrap();
        std::fs::rename(replacement, &file).unwrap();
        assert_eq!(next.wait(Duration::from_millis(200)), Some(true));
    }
    std::fs::remove_dir_all(folder).unwrap();
}
