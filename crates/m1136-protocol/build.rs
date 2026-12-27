fn main() {
    println!("cargo:rerun-if-changed=vendor/jbig_shim.c");
    println!("cargo:rerun-if-changed=vendor/jbigkit/jbig.c");
    println!("cargo:rerun-if-changed=vendor/jbigkit/jbig.h");
    println!("cargo:rerun-if-changed=vendor/jbigkit/jbig_ar.c");
    println!("cargo:rerun-if-changed=vendor/jbigkit/jbig_ar.h");

    #[cfg(feature = "jbigkit")]
    cc::Build::new()
        .file("vendor/jbigkit/jbig.c")
        .file("vendor/jbigkit/jbig_ar.c")
        .file("vendor/jbig_shim.c")
        .include("vendor/jbigkit")
        .opt_level(2)
        .warnings(false)
        .compile("m1136_jbigkit");
}
