pub struct ChildGuard {
    pub child: std::process::Child,
    pub reader: Option<std::thread::JoinHandle<()>>,
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
