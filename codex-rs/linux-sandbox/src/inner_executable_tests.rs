use super::*;
use pretty_assertions::assert_eq;
use std::io::Read;
use std::io::Write;
use std::os::fd::FromRawFd;

fn image_with_seals(seals: libc::c_int) -> File {
    // SAFETY: the name is a NUL-terminated literal and flags are valid.
    let fd = unsafe {
        libc::memfd_create(
            c"inner-image-control".as_ptr(),
            libc::MFD_ALLOW_SEALING | libc::MFD_CLOEXEC,
        )
    };
    assert!(fd >= 0);
    // SAFETY: memfd_create returned a new descriptor owned by this test.
    let mut image = unsafe { File::from_raw_fd(fd) };
    image.write_all(b"exact immutable image bytes").unwrap();
    // SAFETY: image owns fd and F_ADD_SEALS accepts an integer bitmask.
    assert_eq!(unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) }, 0);
    image
}

#[test]
fn named_image_preserves_existing_command_path() {
    let executable = InnerExecutable::resolve().unwrap();
    assert_eq!(executable.path, std::env::current_exe().unwrap());
    assert!(executable.image.is_none());
}

#[test]
fn captured_image_copy_retains_immutable_bytes_from_offset_zero() {
    let image = image_with_seals(libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK);
    let metadata = image.metadata().unwrap();
    let fd = image.as_raw_fd();
    let executable = InnerExecutable {
        path: INNER_IMAGE.into(),
        image: Some(image),
    };
    let mut command = crate::bwrap::BwrapArgs {
        args: vec![
            "--dev".into(),
            "/dev".into(),
            "--unshare-pid".into(),
            "--".into(),
            INNER_IMAGE.into(),
        ],
        preserved_files: vec![],
        synthetic_mount_targets: vec![],
        protected_create_targets: vec![],
    };
    executable.bind_into(&mut command).unwrap();
    assert_eq!(
        command.args,
        vec![
            "--dev".to_string(),
            "/dev".into(),
            "--unshare-pid".into(),
            "--perms".into(),
            "0555".into(),
            "--ro-bind-data".into(),
            fd.to_string(),
            INNER_IMAGE.into(),
            "--".into(),
            INNER_IMAGE.into()
        ]
    );
    let retained = command.preserved_files[0].metadata().unwrap();
    assert_eq!(
        (retained.dev(), retained.ino()),
        (metadata.dev(), metadata.ino())
    );
    let mut copied = Vec::new();
    command.preserved_files[0].read_to_end(&mut copied).unwrap();
    assert_eq!(copied, b"exact immutable image bytes");
}

#[test]
fn anonymous_image_refuses_missing_seals_or_nonregular_input() {
    let required = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
    let mut images = vec![
        File::open("/dev/null").unwrap(),
        tempfile::tempfile().unwrap(),
    ];
    for missing in [libc::F_SEAL_WRITE, libc::F_SEAL_GROW, libc::F_SEAL_SHRINK] {
        images.push(image_with_seals(required & !missing));
    }
    for image in images {
        let executable = InnerExecutable {
            path: INNER_IMAGE.into(),
            image: Some(image),
        };
        let args = vec![
            "--dev".into(),
            "/dev".into(),
            "--".into(),
            INNER_IMAGE.into(),
        ];
        let mut command = crate::bwrap::BwrapArgs {
            args: args.clone(),
            preserved_files: vec![],
            synthetic_mount_targets: vec![],
            protected_create_targets: vec![],
        };
        assert!(executable.bind_into(&mut command).is_err());
        assert_eq!(command.args, args);
        assert!(command.preserved_files.is_empty());
    }
}

#[test]
fn captured_image_refuses_without_private_mount_target() {
    for args in [
        vec!["--".into(), INNER_IMAGE.into()],
        vec![INNER_IMAGE.into()],
    ] {
        let executable = InnerExecutable {
            path: INNER_IMAGE.into(),
            image: Some(image_with_seals(
                libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK,
            )),
        };
        let mut command = crate::bwrap::BwrapArgs {
            args,
            preserved_files: vec![],
            synthetic_mount_targets: vec![],
            protected_create_targets: vec![],
        };
        assert!(executable.bind_into(&mut command).is_err());
        assert!(command.preserved_files.is_empty());
    }
}
