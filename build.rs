fn main() {
    // Manifest and icon are PE resources — they only exist on Windows builds.
    #[cfg(windows)]
    embed_resource::compile("app.rc", embed_resource::NONE);
}
