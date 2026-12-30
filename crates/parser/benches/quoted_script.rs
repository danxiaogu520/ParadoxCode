//! Compare encoding, payload-only decoding, source mapping, and repeated offset queries.

use parser::{decode_quoted_script, decode_quoted_script_text, encode_quoted_script_text};
use std::hint::black_box;
use std::time::Instant;

fn measure(label: &str, fragment: &str, repeats: usize, iterations: usize) {
    let source = format!("\"{}\"", fragment.repeat(repeats));
    let (decoded, map) = decode_quoted_script(&source).unwrap();
    assert_eq!(decode_quoted_script_text(&source).unwrap(), decoded);
    let encoded = encode_quoted_script_text(&decoded);
    assert_eq!(encoded, decoded.replace('\\', "\\\\").replace('"', "\\\""));
    assert_eq!(
        decode_quoted_script_text(&format!("\"{encoded}\"")).unwrap(),
        decoded
    );
    let mut total = 0;
    let start = Instant::now();
    for _ in 0..iterations {
        let value = black_box(encode_quoted_script_text(black_box(&decoded)));
        total += value.len();
    }
    println!(
        "{label} encode: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    assert_eq!(total, encoded.len() * iterations);

    let mut total = 0;
    let start = Instant::now();
    for _ in 0..iterations {
        let value = black_box(decode_quoted_script_text(black_box(&source)).unwrap());
        total += value.len();
    }
    println!(
        "{label} text: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    assert_eq!(total, decoded.len() * iterations);

    let start = Instant::now();
    for _ in 0..iterations {
        black_box(decode_quoted_script(black_box(&source)).unwrap());
    }
    println!("{label} map: {:.3} ms", start.elapsed().as_secs_f64() * 1e3);
    let mut sum = 0u64;
    let start = Instant::now();
    for _ in 0..iterations {
        for offset in (0..=decoded.len() as u32).step_by(31) {
            let mapped = map.decoded_offset(black_box(offset)).unwrap();
            assert_eq!(map.source_offset(mapped), Some(offset));
            sum += u64::from(mapped);
        }
    }
    println!(
        "{label} lookup: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    println!(
        "{label} {} bytes {} decoded {sum} checksum",
        source.len(),
        decoded.len()
    );
}

fn main() {
    let n = std::env::var("PDC_BENCH_QUOTED_REPEATS")
        .map_or(if cfg!(debug_assertions) { 300 } else { 16384 }, |s| {
            s.parse::<usize>().expect("quoted fragment count")
        });
    assert!(n > 0);
    measure("short", "ABC.1", 1, n);
    measure("plain", "set_country_flag = yes # 中文内容\n", n, 1);
    measure("mixed", "text = \\\"中文🚀\\\" # note \\n \\\\ \n", n, 1);
    measure("escapes", &"\\\"\\\\".repeat(8), n, 1);
}
