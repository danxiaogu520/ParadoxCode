//! Synthetic localisation load, display and transparent-save workloads.

use std::fmt::Write;
use std::hint::black_box;
use std::time::Instant;

use transcode::{
    Classification, Direction, EscapeSet, Profile, classify_text, convert_editor_buffer,
    decode_text, decode_value, encode_text, read_localisation_view, save_localisation_view,
};

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = black_box(f());
    println!("{label}: {:.3} ms", start.elapsed().as_secs_f64() * 1e3);
    result
}

// Transparent file saves use an extra original/edited frame when
// exceptions must survive. Include both a literal and a damaged marker.
const EXCEPTIONS: &str = "# ˜\r\n# \x10 T\r\n";

fn main() {
    let rows = std::env::var("PDC_BENCH_LINES")
        .map_or(if cfg!(debug_assertions) { 500 } else { 50_000 }, |s| {
            s.parse::<usize>().expect("line count")
        });
    assert!(rows > 0);
    let mut source = String::from("\u{feff}l_english:\r\n");
    for i in 0..rows {
        write!(
            source,
            " city_{i}:0 \"与邻国贸易，修建新的港口。$TRADE$\"\r\n"
        )
        .unwrap();
    }
    let canonical = EscapeSet::Paratranz;
    let encoded = time("encode", || encode_text(&source, canonical).unwrap());
    println!(
        "rows {rows}, source {} bytes, encoded {} bytes",
        source.len(),
        encoded.len()
    );
    assert_eq!(
        time("readable classification", || classify_text(&source)),
        Classification::Readable
    );
    assert_eq!(
        time("escaped classification", || classify_text(&encoded)),
        Classification::Escaped
    );
    let decoded = time("decode", || decode_text(&encoded));
    assert!(decoded.broken_sequences.is_empty() && decoded.text == source);
    drop(decoded);
    let plain = "The new port is now open for trade. $TRADE$";
    let display_bytes = time("plain previews", || {
        (0..rows)
            .map(|_| black_box(decode_value(black_box(plain))).len())
            .sum::<usize>()
    });
    assert_eq!(display_bytes, plain.len() * rows);
    let display_bytes = time("escaped previews", || {
        encoded
            .lines()
            .map(|line| black_box(decode_value(line)).len())
            .sum::<usize>()
    });
    assert_eq!(display_bytes, source.lines().map(str::len).sum::<usize>());
    let disk = encoded.as_bytes();
    let view = time("open", || read_localisation_view(disk).unwrap());
    assert!(view == source.as_bytes());
    let encoded_again = time("editor encode", || {
        convert_editor_buffer(&view, Profile::Localisation, Direction::Encode(canonical)).unwrap()
    });
    assert!(encoded_again == disk);
    drop(encoded_again);
    let exceptional = [disk, EXCEPTIONS.as_bytes()].concat();
    let disk = exceptional.as_slice();
    for (label, offset) in [
        ("first edit", source.find("贸易").unwrap()),
        ("last edit", source.rfind("贸易").unwrap()),
    ] {
        let mut edited = source.clone();
        edited.replace_range(offset..offset + "贸易".len(), "交流");
        check_save(label, disk, &edited);
    }
    if std::env::var_os("PDC_BENCH_EDITS").is_some() {
        let first = source.find(" city_").unwrap();
        let last = source.rfind(" city_").unwrap();
        let middle = if rows > 1 {
            source.find(&format!(" city_{}:", rows / 2)).unwrap()
        } else {
            first
        };
        let line_end = middle + source[middle..].find('\n').unwrap() + 1;
        let insert = " new:0 \"新城市\"\r\n new_b:0 \"新港口\"\r\n";
        for (label, range, replacement) in [
            ("insert", middle..middle, insert),
            ("append", source.len()..source.len(), insert),
            ("delete", middle..line_end, ""),
            ("replace", middle..line_end, insert),
        ] {
            let mut edited = source.clone();
            edited.replace_range(range, replacement);
            check_save(label, disk, &edited);
        }
        let mut edited = source.clone();
        for offset in [last, first] {
            edited.insert_str(offset, "suffix_");
        }
        check_save("separate edits", disk, &edited);
        check_save("all lines", disk, &source.replace("贸易", "通商"));
    }
}

fn check_save(label: &str, disk: &[u8], edited: &str) {
    let text = [edited, EXCEPTIONS].concat();
    let saved = time(label, || {
        save_localisation_view(disk, text.as_bytes()).unwrap()
    });
    let expected = encode_text(edited, EscapeSet::Paratranz).unwrap();
    assert!(saved.strip_suffix(EXCEPTIONS.as_bytes()) == Some(expected.as_bytes()));
    assert!(read_localisation_view(&saved).unwrap() == text.as_bytes());
}
