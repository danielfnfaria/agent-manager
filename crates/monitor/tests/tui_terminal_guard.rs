//! Task 13.3, in-process part: guard with an injected writer and `panic hook`.
//! This file is its own test process: the hook is process-global.

use monitor::tui::terminal::{ENTER_SEQUENCE, Guard, RESTORE_SEQUENCE, install_hook_with};
use std::sync::{Arc, Mutex};

/// Writer that accumulates into a shared `Vec`, to be read after the `Drop`.
#[derive(Clone, Default)]
struct Record(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Record {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("record").extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Record {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("record")).into_owned()
    }
}

#[test]
fn dropped_guard_emits_the_restore_and_panic_restores_before_the_message() {
    // 1. Dropped guard: entry on open, restore on Drop.
    let record = Record::default();
    {
        let _guarda = Guard::with_writer(record.clone()).expect("guard");
        assert_eq!(record.text(), ENTER_SEQUENCE);
    }
    assert_eq!(record.text(), format!("{ENTER_SEQUENCE}{RESTORE_SEQUENCE}"));
    for expected in ["\x1b[?1049l", "\x1b[?25h"] {
        assert!(RESTORE_SEQUENCE.contains(expected));
    }

    // 2. Explicit restore followed by Drop: only once.
    let record = Record::default();
    {
        let mut guard = Guard::with_writer(record.clone()).expect("guard");
        guard.restore();
        guard.restore();
    }
    assert_eq!(record.text().matches(RESTORE_SEQUENCE).count(), 1);

    // 3. Panic: the hook restores and only then the message comes out, in the same record.
    let record = Record::default();
    let (to_restore, for_message) = (record.clone(), record.clone());
    install_hook_with(
        move || {
            use std::io::Write;
            to_restore
                .clone()
                .write_all(RESTORE_SEQUENCE.as_bytes())
                .expect("write");
        },
        move |info| {
            use std::io::Write;
            let text = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .unwrap_or("?");
            for_message
                .clone()
                .write_all(format!("MESSAGE:{text}").as_bytes())
                .expect("write");
        },
    );
    let result = std::panic::catch_unwind(|| {
        let _guarda = Guard::with_writer(std::io::sink()).expect("guard");
        panic!("deliberate panic");
    });
    let _ = std::panic::take_hook();
    assert!(result.is_err());
    let output = record.text();
    let restore = output.find(RESTORE_SEQUENCE).expect("restore");
    let message = output.find("MESSAGE:deliberate panic").expect("message");
    assert!(restore < message, "restore after the message: {output:?}");
}
