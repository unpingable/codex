use super::*;
use pretty_assertions::assert_eq;

#[test]
fn named_image_preserves_existing_command_path() {
    let executable = InnerExecutable::resolve().unwrap();
    assert_eq!(executable.path, std::env::current_exe().unwrap());
    assert!(executable.image.is_none());
}

#[test]
fn captured_image_mount_retains_exact_descriptor_identity() {
    let image = File::open("/proc/self/exe").unwrap();
    let metadata = image.metadata().unwrap();
    let fd = image.as_raw_fd();
    let executable = InnerExecutable { path: INNER_IMAGE.into(), image: Some(image) };
    let mut command = crate::bwrap::BwrapArgs {
        args: vec!["--dev".into(), "/dev".into(), "--unshare-pid".into(), "--".into(), INNER_IMAGE.into()],
        preserved_files: vec![], synthetic_mount_targets: vec![], protected_create_targets: vec![],
    };
    executable.bind_into(&mut command).unwrap();
    assert_eq!(command.args, vec!["--dev".to_string(), "/dev".into(), "--unshare-pid".into(), "--ro-bind-fd".into(), fd.to_string(), INNER_IMAGE.into(), "--".into(), INNER_IMAGE.into()]);
    let retained = command.preserved_files[0].metadata().unwrap();
    assert_eq!((retained.dev(), retained.ino()), (metadata.dev(), metadata.ino()));
}

#[test]
fn captured_image_refuses_without_private_mount_target() {
    for args in [vec!["--".into(), INNER_IMAGE.into()], vec![INNER_IMAGE.into()]] {
        let executable = InnerExecutable { path: INNER_IMAGE.into(), image: Some(File::open("/proc/self/exe").unwrap()) };
        let mut command = crate::bwrap::BwrapArgs {
            args, preserved_files: vec![], synthetic_mount_targets: vec![], protected_create_targets: vec![],
        };
        assert!(executable.bind_into(&mut command).is_err());
        assert!(command.preserved_files.is_empty());
    }
}
