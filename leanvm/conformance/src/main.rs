//! Produce or check a single Ethereum aggregation node in a fresh process, or compile its guest alone.

use std::env;
use std::fs;
use std::path::Path;
use std::time::Instant;

use aggregation::{AggregateClaims, AggregateProof, OutputClaims, aggregate, unified_guest};
use dispatch::TieredProver;

#[global_allocator]
static ALLOCATOR: allocator::Jemalloc = allocator::Jemalloc;

type Node = (AggregateClaims, AggregateProof);

fn load(dir: &Path) -> Node {
    let claims = fs::read(dir.join("claims")).expect("read claims");
    let proof = fs::read(dir.join("proof")).expect("read proof");
    (
        AggregateClaims::from_bytes(&claims).expect("decode claims"),
        AggregateProof::from_bytes(&proof).expect("decode proof"),
    )
}

fn seed(tag: u8, index: usize) -> [u8; 32] {
    let mut bytes = [tag; 32];
    bytes[..8].copy_from_slice(&(index as u64).to_le_bytes());
    bytes
}

fn prove(root: &Path, case: &str, size: usize) -> Node {
    let mut xmss = Vec::new();
    let mut sphincs = Vec::new();
    let mut children = Vec::new();
    let mut blobs = Vec::new();
    let mut rate = 1;
    match case {
        "xmss" | "second" => {
            rate = 2;
            let tag = if case == "xmss" { 17 } else { 18 };
            xmss = TieredProver::map_collect(size, |i| {
                let key = lean_xmss::LeanXmssExpandedSecretKey::pruned(&seed(tag, i), 4).expect("valid pruning");
                let msg = [21; lean_xmss::MESSAGE_LEN];
                (key.public_key(), msg, lean_xmss::sign(&key, &msg, 0))
            });
        }
        "sphincs" => {
            sphincs = TieredProver::map_collect(size, |i| {
                let key = lean_sphincs::LeanSphincsExpandedSecretKey::new(&seed(42, i));
                let mut msg = [22; lean_sphincs::MESSAGE_LEN];
                msg[..8].copy_from_slice(&(i as u64).to_le_bytes());
                (key.public_key(), msg, key.sign(&msg))
            });
        }
        "da" => {
            for row in 0..size {
                blobs.push(std::array::from_fn(|i| {
                    let index = row * lean_da::BLOB_SYMBOLS + i;
                    (index as u128 + 1) * ((1 << 64) + 3)
                }));
            }
        }
        "recursion" | "mixed" | "mixed-da" => {
            let inputs = match case {
                "recursion" => ["xmss", "second"],
                "mixed" => ["xmss", "sphincs"],
                _ => ["mixed", "da"],
            };
            children.extend(inputs.map(|name| load(&root.join(name))));
        }
        _ => panic!("unknown case"),
    }
    let mut expected = AggregateClaims::default();
    expected.lean_xmss.extend(xmss.iter().map(|(key, msg, _)| (*key, *msg)));
    expected
        .lean_sphincs
        .extend(sphincs.iter().map(|(key, msg, _)| (*key, *msg)));
    for (claims, _) in &children {
        expected.lean_xmss.extend_from_slice(&claims.lean_xmss);
        expected.lean_sphincs.extend_from_slice(&claims.lean_sphincs);
    }
    expected.lean_xmss.sort_unstable();
    expected.lean_sphincs.sort_unstable();
    let _ = unified_guest();
    let start = Instant::now();
    let matrix = (!blobs.is_empty()).then(|| lean_da::BlobMatrix::build(&blobs).expect("valid blob count"));
    let (claims, proof, stats) =
        aggregate(&children, xmss, sphincs, matrix.as_ref(), OutputClaims::All, rate).expect("prove Ethereum guest");
    let elapsed = start.elapsed().as_nanos();
    println!("{elapsed} {} {}", bench_harness::peak_rss_bytes(), stats.cycles);
    expected.da_commitment = matrix
        .as_ref()
        .map(lean_da::BlobMatrix::commitment)
        .or_else(|| children.iter().find_map(|(child, _)| child.da_commitment));
    assert_eq!(claims, expected);
    (claims, proof)
}

/// Write the guest's stacked bytecode: the one program every node proves.
fn write_bytecode(dir: &Path) {
    let code: Vec<_> = unified_guest()
        .stacked_bytecode()
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    fs::create_dir_all(dir).expect("create output directory");
    fs::write(dir.join("bytecode"), code).expect("write bytecode");
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let [mode, root, case, threads, size] = args.as_slice() else {
        panic!("expected prove|verify|guest ROOT CASE THREADS SIZE");
    };
    // With `BENCH_TRACING` set, the prover's stages go to the standard output as a tree (`tools/ab_times.py`).
    bench_harness::init_tracing_from_env();
    TieredProver::set_num_threads(threads.parse().expect("thread count"));
    TieredProver::set_low_memory(false);
    TieredProver::init();
    let root = Path::new(root);
    let dir = root.join(case);
    match mode.as_str() {
        "prove" => {
            let (claims, proof) = prove(root, case, size.parse().expect("case size"));
            write_bytecode(&dir);
            fs::write(dir.join("proof"), proof.to_bytes()).expect("write proof");
            fs::write(dir.join("claims"), claims.to_bytes()).expect("write claims");
            assert!(proof.__verify_with(&claims, |guest, input, bytes| {
                fs::write(dir.join("input"), input).expect("write public input");
                verifier::verify_execution(guest.bytecode(), input, bytes).is_ok()
            }));
        }
        "verify" => {
            let (claims, proof) = load(&dir);
            assert!(proof.verify(&claims));
        }
        // The guest alone, proving nothing: its constants are the machine's layout, so its bytecode shows any
        // change of it.
        "guest" => write_bytecode(&dir),
        _ => panic!("unknown mode"),
    }
}
