fn main() {
    println!("cargo:rerun-if-changed=cpp/frontier_ggml.h");
    println!("cargo:rerun-if-changed=cpp/frontier_ggml.cpp");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include("cpp")
        .include("cpp/ggml_include")
        .file("cpp/frontier_ggml.cpp")
        .warnings(false);

    if build.get_compiler().is_like_msvc() {
        build.flag("/O2");
    } else {
        build.flag("-O3");
    }

    build.compile("frontier_ggml");
}
