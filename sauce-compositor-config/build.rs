use std::path::PathBuf;

fn main() {
    let schema_dir = PathBuf::from("../sauce-compositor-ipc/schema");
    let proto = schema_dir.join("config.proto");
    println!("cargo:rerun-if-changed={}", proto.display());

    let descriptors = protox::compile([&proto], [&schema_dir]).expect("config.proto must compile");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("config.desc");
    std::fs::write(out, prost::Message::encode_to_vec(&descriptors))
        .expect("write config.desc");
}
