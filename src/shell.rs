//! Whether the player's shell finds programs in ~/.local/bin, and what to write where it doesn't.

use std::path::{Path, PathBuf};

const FOLDER: &str = ".local/bin";

#[derive(Debug, PartialEq)]
enum Shell {
    Bash,
    Zsh,
    Fish,
    Other,
}

/// What to say about it, if anything. The files are the player's: nothing is written to them.
pub fn advice(home: &Path, command: &Path) -> Option<String> {
    let folder = command.parent()?;
    if std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == folder)) {
        return None;
    }
    let shell = match std::env::var("SHELL").unwrap_or_default().rsplit('/').next() {
        Some("bash") => Shell::Bash,
        Some("zsh") => Shell::Zsh,
        Some("fish") => Shell::Fish,
        _ => Shell::Other,
    };
    let until = format!("until then it is {}", command.display());
    Some(if at_login(&shell, home, Path::new("/etc")) {
        format!("the command waydroid-pogue is found once you have logged out and in again; {until}")
    } else {
        format!("for the command waydroid-pogue to be found, write this once and open a new terminal; {until}\n\n    {}\n", line(&shell))
    })
}

fn line(shell: &Shell) -> &'static str {
    match shell {
        Shell::Bash => r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc"#,
        Shell::Zsh => r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc"#,
        Shell::Fish => "fish_add_path ~/.local/bin",
        Shell::Other => r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.profile"#,
    }
}

/// Whether one of the files the shell reads names the folder: many systems' add it at a login, if it is there by then.
fn at_login(shell: &Shell, home: &Path, etc: &Path) -> bool {
    let inside = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let mut files = match shell {
        Shell::Fish => [vec![home.join(".config/fish/config.fish"), home.join(".config/fish/fish_variables"), etc.join("fish/config.fish")], inside(home.join(".config/fish/conf.d")), inside(etc.join("fish/conf.d"))].concat(),
        Shell::Zsh => {
            let own = [".zshenv", ".zprofile", ".zshrc", ".zlogin"].map(|f| home.join(f));
            let all = ["zsh/zshenv", "zsh/zprofile", "zsh/zshrc", "zshenv", "zprofile", "zshrc"].map(|f| etc.join(f));
            [own.to_vec(), all.to_vec()].concat()
        }
        _ => {
            // (of the first three, bash reads only one)
            let first = [".bash_profile", ".bash_login", ".profile"].iter().map(|f| home.join(f)).find(|f| f.exists());
            let mut v = [first.into_iter().collect(), vec![etc.join("profile")], inside(etc.join("profile.d"))].concat();
            if *shell == Shell::Bash {
                v.extend([home.join(".bashrc"), etc.join("bash.bashrc"), etc.join("bashrc")]);
            }
            v
        }
    };
    files.extend(inside(home.join(".config/environment.d")));
    files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).any(|t| t.lines().any(|l| !l.trim_start().starts_with('#') && l.contains(FOLDER)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_adds_the_folder_at_a_login() {
        let dir = crate::sys::test_dir("shell");
        let (home, etc) = (dir.join("home"), dir.join("etc"));
        std::fs::create_dir_all(home.join(".config/fish/conf.d")).unwrap();
        std::fs::create_dir_all(etc.join("profile.d")).unwrap();
        let has = |s: Shell| at_login(&s, &home, &etc);
        assert!(![Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Other].map(has).contains(&true));
        // Debian and Ubuntu, which zsh and fish don't read
        std::fs::write(home.join(".profile"), "# PATH=~/.local/bin\n").unwrap();
        assert!(!has(Shell::Bash));
        std::fs::write(home.join(".profile"), "if [ -d \"$HOME/.local/bin\" ] ; then\n  PATH=\"$HOME/.local/bin:$PATH\"\nfi\n").unwrap();
        assert_eq!([Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Other].map(has), [true, false, false, true]);
        // bash doesn't get to .profile then
        std::fs::write(home.join(".bash_profile"), "[ -f ~/.bashrc ] && . ~/.bashrc\n").unwrap();
        assert!(!has(Shell::Bash));
        // Fedora
        std::fs::write(home.join(".bashrc"), "PATH=\"$HOME/.local/bin:$HOME/bin:$PATH\"\n").unwrap();
        assert!(has(Shell::Bash));
        std::fs::write(home.join(".config/fish/conf.d/a.fish"), "fish_add_path ~/.local/bin\n").unwrap();
        assert!(has(Shell::Fish) && !has(Shell::Zsh));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
