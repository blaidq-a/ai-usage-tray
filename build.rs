fn main() {
    if std::path::Path::new("assets/icons/app.ico").exists() {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icons/app.ico");
        res.set("ProductName", "AI Usage Tray");
        res.set("FileDescription", "Lightweight AI Usage & Quota Monitor");
        let _ = res.compile();
    }
}
