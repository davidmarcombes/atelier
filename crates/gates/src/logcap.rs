//! Capping a gate's log: keep the head and the tail, with a marker saying
//! how much was cut, so the result is never longer than the cap.

/// `bytes`, or its head and tail around a truncation marker when it is
/// longer than `max`. The result is at most `max` bytes (for `max` ≥ the
/// marker's length; below that only the marker is kept).
pub fn cap(bytes: &[u8], max: usize) -> Vec<u8> {
    if bytes.len() <= max {
        return bytes.to_vec();
    }
    // The marker's length depends on the number in it; a cut of n bytes
    // never needs more digits than `bytes.len()`.
    let marker = |cut: usize| format!("\n[… gates: {cut} bytes truncated …]\n").into_bytes();
    let room = max.saturating_sub(marker(bytes.len()).len());
    let head = room / 2;
    let tail = room - head;
    let cut = bytes.len() - head - tail;
    let mut out = Vec::with_capacity(max);
    out.extend_from_slice(&bytes[..head]);
    out.extend_from_slice(&marker(cut));
    out.extend_from_slice(&bytes[bytes.len() - tail..]);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn short_logs_are_kept_whole() {
        assert_eq!(cap(b"hello", 5), b"hello");
        assert_eq!(cap(b"", 0), b"");
    }

    #[test]
    fn long_logs_keep_head_and_tail() {
        let log: Vec<u8> = (0..10_000u32)
            .map(|i| b"abcdefghijklmnopqrstuvwxyz"[(i % 26) as usize])
            .collect();
        let out = cap(&log, 1000);
        assert!(out.len() <= 1000, "{}", out.len());
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("abcdefghij"));
        assert!(text.contains("bytes truncated"));
        let tail = &log[log.len() - 100..];
        assert!(out.ends_with(tail));
    }

    proptest! {
        #[test]
        fn never_longer_than_the_cap(len in 0usize..5000, max in 64usize..3000) {
            let log = vec![b'x'; len];
            let out = cap(&log, max);
            prop_assert!(out.len() <= max);
            if len <= max {
                prop_assert_eq!(out.len(), len);
            } else {
                // Says how many bytes are gone, and they add up.
                let text = String::from_utf8_lossy(&out).into_owned();
                let cut: usize = text
                    .split("gates: ").nth(1).unwrap()
                    .split(' ').next().unwrap()
                    .parse().unwrap();
                prop_assert_eq!(text.matches('x').count() + cut, len);
            }
        }
    }
}
