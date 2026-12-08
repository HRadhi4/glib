fn main() {
    // the Glib icon on glib.exe (Windows only)
    #[cfg(windows)]
    {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("../../assets/glib.ico");
        r.set("FileDescription", "Glib");
        r.set("ProductName", "Glib");
        if let Err(e) = r.compile() {
            println!("cargo:warning=icon not added: {e}");
        }
    }
}
