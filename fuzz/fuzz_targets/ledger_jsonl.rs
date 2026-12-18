//! Any bytes as a ledger events file: parsing never panics, and every event
//! it accepts re-encodes to a line that parses back to the same event.
#![no_main]

use ledger::store::parse_lines;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(events) = parse_lines(data, "fuzz", None) else {
        return;
    };
    for e in &events {
        let line = e.to_line().expect("an accepted event must serialize");
        assert!(!line.contains('\n'));
        let back = parse_lines(line.as_bytes(), "fuzz", None).expect("re-encoded event must parse");
        assert_eq!(back.as_slice(), std::slice::from_ref(e));
    }
    // Derived state is total over whatever was accepted.
    let _ = ledger::state::candidates(&events);
    let _ = ledger::state::conflicts(&events);
});
