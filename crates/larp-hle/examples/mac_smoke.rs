//! Run only the locally built synthetic title beside this test harness.
//! This keeps the CLI's required streaming and copyback hooks unconditional.
use std::sync::Arc;

use larp_hle::{HleResolver, runtime};
use larp_loader::UnimplementedPolicy;

fn main() {
    larp_core::logging::init();
    assert!(larp_core::host::on_macos() && larp_core::host::on_rosetta());
    let path = std::env::current_exe().unwrap().with_file_name("stand-in.exe");
    let config = larp_core::Config::load().unwrap();
    let prepared = larp_loader::prepare(&std::fs::read(&path).unwrap()).unwrap();
    let cache = config.cache_subdir("fixture").unwrap();
    let image = larp_loader::load(&prepared, &cache).unwrap();
    runtime::set_main_image(image.base());
    runtime::set_image_path(image.base(), &path);
    larp_hle::modules::kernel::set_title_args(&path, &[]);
    runtime::set_title(runtime::Title {
        storage: config.data_subdir("fixture/storage").unwrap(),
        ..Default::default()
    });
    larp_loader::report_crashes();
    let report = image.bind_imports(&HleResolver::default(), UnimplementedPolicy::Trap).unwrap();
    assert!(report.missing.is_empty(), "fixture imports: {:?}", report.missing);
    // SAFETY: the test owns this prepared fixture, all imports have been
    // bound and the fixture has no title DLLs. Only this thread starts it.
    let main = unsafe { Arc::new(image).spawn_main(vec![], larp_hle::modules::placement::title_thread) }.unwrap();
    assert_eq!(main.join().unwrap().unwrap(), 0);
}
