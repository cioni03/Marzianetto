fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=packaging/assets/marzianetto.ico");
        let mut resource = winres::WindowsResource::new();
        resource
            .set_icon("packaging/assets/marzianetto.ico")
            .set("ProductName", "marzianetto")
            .set("FileDescription", "marzianetto")
            .set("OriginalFilename", "marzianetto.exe");
        resource
            .compile()
            .expect("failed to embed Windows application icon");
    }
}
