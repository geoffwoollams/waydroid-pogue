//! Android's start-up scripts, as they are run here: the images' own, with what only holds a start up left out. They are
//! changed when Android starts and laid over the image's, so an image doesn't have to be made anew for it.

/// The scripts that are changed, by their place in the system image.
pub const FILES: [&str; 2] = ["system/etc/init/hw/init.rc", "system/etc/init/hw/init.zygote64_32.rc"];

/// Programs init waits for one after another before it starts the first app process, and which have nothing to do here:
/// a check of signed system updates, snapshots for taking an update back, a folder of Android's virtual
/// machines, time zone updates, and a file attribute the player's disk doesn't have. (The loading of keys before them
/// stays: while it runs, vold gets ready, and the command after it would otherwise wait a tenth of a second for that.)
const IDLE: [&str; 6] = [
    "exec -- /system/bin/fsverity_init --lock",
    "exec - virtualizationservice system -- /bin/rm -rf /data/misc/virtualizationservice",
    "exec - media_rw media_rw -- /system/bin/chattr +F /data/media",
    "exec_start apexd-snapshotde",
    "exec - system system -- /system/bin/tzdatacheck ",
    "exec_start update_verifier_nonencrypted",
];

/// Has the process that starts 32-bit apps load its classes when it starts, beside the 64-bit one, and not when the first
/// app is wanted: Android starts its apps one after another, so the first 64-bit one waited for that too.
const LAZY: &str = " --enable-lazy-preload";

/// The script as it is run here, or None where nothing of it changes. Lines keep their numbers.
pub fn quicker(text: &str) -> Option<String> {
    let mut changed = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let command = line.trim();
            if IDLE.iter().any(|idle| if idle.ends_with(' ') { command.starts_with(idle) } else { command == *idle }) {
                changed = true;
                format!("    # (left out) {command}")
            } else if command.starts_with("service zygote_secondary ") && line.contains(LAZY) {
                changed = true;
                line.replace(LAZY, "")
            } else {
                line.to_owned()
            }
        })
        .collect();
    changed.then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_named_goes() {
        let rc = "on post-fs-data\n    exec_start derive_sdk\n    exec_start apexd-snapshotde\n    exec - system system -- /system/bin/tzdatacheck /a /b\n    exec -- /system/bin/fsverity_init --lock\n    exec_start apexd-snapshotde-later\n";
        let new = quicker(rc).unwrap();
        assert_eq!(new.lines().count(), rc.lines().count());
        assert!(new.ends_with('\n') && new.contains("    exec_start derive_sdk\n") && new.contains("    exec_start apexd-snapshotde-later\n"));
        assert_eq!(new.lines().filter(|l| l.trim_start().starts_with('#')).count(), 3);
        assert_eq!(quicker("on boot\n    start netd\n"), None);
    }

    #[test]
    fn the_second_zygote_is_not_lazy() {
        let rc = "service zygote /system/bin/app_process64 -Xzygote --zygote\nservice zygote_secondary /system/bin/app_process32 -Xzygote --zygote --socket-name=zygote_secondary --enable-lazy-preload\n    class main\n";
        let new = quicker(rc).unwrap();
        assert!(new.contains("--socket-name=zygote_secondary\n    class main") && !new.contains("lazy"));
    }
}
