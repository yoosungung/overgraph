use overgraph_index::csc::{build_csr, read_csc, write_csc, EdgeIndex};
use overgraph_index::key_codec::encode_key;
use overgraph_index::key_table::{read_key_table, write_key_table, KeyTable};
use overgraph_target::TargetValue;

#[test]
fn key_and_csc_roundtrip_and_transpose() {
    let dir = tempfile::tempdir().unwrap();
    let k1 = encode_key(&[TargetValue::Int(1)]).unwrap();
    let k2 = encode_key(&[TargetValue::Int(2)]).unwrap();
    let table = KeyTable::from_sorted(vec![k1.clone(), k2.clone()]);
    let path = dir.path().join("Customer");
    write_key_table(&path, &table).unwrap();
    let loaded = read_key_table(&path).unwrap();
    assert_eq!(loaded.ordinal(&k2), Some(1));

    let csr = build_csr(2, 2, vec![(0, 1, 0), (0, 1, 1)]);
    let csc_path = dir.path().join("BOUGHT.csc");
    write_csc(&csc_path, &csr).unwrap();
    let loaded = read_csc(&csc_path).unwrap();
    assert_eq!(loaded.expand(0), vec![(1, 0), (1, 1)]);
    let idx = EdgeIndex::new("BOUGHT".into(), loaded);
    let rev = idx.reverse();
    assert_eq!(rev.expand(1).len(), 2);
}
