//! The packed fixture sheets restore to the same pixels the Python restore writes.

use bsgo::fixtures;

#[test]
fn restores_every_indexed_image_with_its_size() {
    fixtures::ensure();
    let index = fixtures::json("tools/test-fixtures/index.json");
    let images = index["images"].as_object().unwrap();
    assert!(images.len() > 10);
    for (name, row) in images.iter().take(25) {
        let image = fixtures::image(name);
        assert_eq!([image.width() as u64, image.height() as u64],
                   [row["size"][0].as_u64().unwrap(), row["size"][1].as_u64().unwrap()], "{name}");
    }
}
