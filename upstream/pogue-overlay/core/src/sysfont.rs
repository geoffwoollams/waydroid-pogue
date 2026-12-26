//! The system's fonts, for the characters of a game's name that the built-in ones lack. fontconfig is opened when it is
//! first needed and isn't linked, so a program runs without it: then the usual font folders are looked through.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A font file mapped into memory: a CJK font has some 20 MB, of which a name needs a few pages.
struct Mapped(*const u8, usize);
// SAFETY: the mapping is private, read only and stays until this is dropped.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: as mapped, see above.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: mapped with this size by `map`.
        unsafe { libc::munmap(self.0 as *mut c_void, self.1) };
    }
}

pub fn map(path: &Path) -> std::io::Result<Arc<dyn AsRef<[u8]> + Send + Sync>> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len() as usize;
    if size == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    // SAFETY: a new private mapping of an open file.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
    if p == libc::MAP_FAILED {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Arc::new(Mapped(p.cast(), size)))
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Opaque(*mut c_void);

macro_rules! fontconfig {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Fontconfig { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Fontconfig {
            fn open() -> Option<Self> {
                // SAFETY: fontconfig's own functions, by their names, with the types its header gives them. The
                // library is never closed.
                unsafe {
                    let library = libc::dlopen(c"libfontconfig.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                    if library.is_null() { return None; }
                    Some(Self { $($name: {
                        let f = libc::dlsym(library, concat!(stringify!($name), "\0").as_ptr().cast());
                        if f.is_null() { return None; }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(f)
                    },)* })
                }
            }
        }
    };
}

fontconfig! {
    FcPatternCreate: fn() -> Opaque;
    FcPatternDestroy: fn(Opaque);
    FcPatternAddCharSet: fn(Opaque, *const c_char, Opaque) -> c_int;
    FcPatternAddString: fn(Opaque, *const c_char, *const c_char) -> c_int;
    FcPatternAddInteger: fn(Opaque, *const c_char, c_int) -> c_int;
    FcPatternAddBool: fn(Opaque, *const c_char, c_int) -> c_int;
    FcPatternGetString: fn(Opaque, *const c_char, c_int, *mut *const c_char) -> c_int;
    FcPatternGetInteger: fn(Opaque, *const c_char, c_int, *mut c_int) -> c_int;
    FcCharSetCreate: fn() -> Opaque;
    FcCharSetDestroy: fn(Opaque);
    FcCharSetAddChar: fn(Opaque, u32) -> c_int;
    FcConfigSubstitute: fn(Opaque, Opaque, c_int) -> c_int;
    FcDefaultSubstitute: fn(Opaque);
    FcFontMatch: fn(Opaque, Opaque, *mut c_int) -> Opaque;
}

pub struct Found {
    pub path: PathBuf,
    pub index: u32,
}

#[derive(Default)]
pub struct SystemFonts {
    library: Option<Option<Fontconfig>>,
    files: Option<Vec<PathBuf>>,
}

impl SystemFonts {
    /// Fonts that may have `characters`, the likeliest first. The caller checks: a font need not have them all.
    pub fn find(&mut self, characters: &[char], language: &str, bold: bool) -> Vec<Found> {
        match self.library.get_or_insert_with(Fontconfig::open) {
            Some(fc) => fc.best(characters, language, bold).into_iter().collect(),
            None => self.search_folders(bold),
        }
    }

    #[cfg(test)]
    pub fn without_fontconfig(files: Vec<PathBuf>) -> Self {
        Self { library: Some(None), files: Some(files) }
    }

    /// Whether `find` picks a font for the characters; without fontconfig it gives all there are.
    pub fn knows_the_best(&self) -> bool {
        matches!(self.library, Some(Some(_)))
    }

    fn search_folders(&mut self, bold: bool) -> Vec<Found> {
        let files = self.files.get_or_insert_with(|| {
            let mut folders: Vec<PathBuf> = ["/usr/share/fonts", "/usr/local/share/fonts", "/run/host/fonts"].map(Into::into).into();
            if let Some(home) = std::env::var_os("HOME") {
                folders.extend([".local/share/fonts", ".fonts"].map(|f| Path::new(&home).join(f)));
            }
            font_files(folders)
        });
        let rank = |p: &PathBuf| {
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            let odd = ["italic", "oblique", "mono", "serif", "condensed", "light", "thin", "black"];
            (odd.iter().filter(|w| name.contains(**w)).count(), name.contains("bold") != bold, !name.contains("noto"))
        };
        files.sort_by_cached_key(rank);
        files.iter().map(|path| Found { path: path.clone(), index: 0 }).collect()
    }
}

fn font_files(mut folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut looked = 0;
    while let Some(folder) = folders.pop() {
        looked += 1;
        if looked > 2000 || files.len() > 5000 {
            break;
        }
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|e| ["ttf", "otf", "ttc", "otc"].iter().any(|k| e.eq_ignore_ascii_case(k))) {
                files.push(path);
            }
        }
    }
    files
}

impl Fontconfig {
    fn best(&self, characters: &[char], language: &str, bold: bool) -> Option<Found> {
        let language = CString::new(language).ok()?;
        let none = Opaque(std::ptr::null_mut());
        // SAFETY: fontconfig's documented calls; what it hands out is freed once and not used after.
        unsafe {
            let set = (self.FcCharSetCreate)();
            for c in characters {
                (self.FcCharSetAddChar)(set, *c as u32);
            }
            let pattern = (self.FcPatternCreate)();
            (self.FcPatternAddCharSet)(pattern, c"charset".as_ptr(), set);
            (self.FcPatternAddString)(pattern, c"family".as_ptr(), c"sans-serif".as_ptr());
            (self.FcPatternAddString)(pattern, c"lang".as_ptr(), language.as_ptr());
            (self.FcPatternAddInteger)(pattern, c"weight".as_ptr(), if bold { 200 } else { 80 });
            (self.FcPatternAddBool)(pattern, c"scalable".as_ptr(), 1);
            (self.FcPatternAddBool)(pattern, c"color".as_ptr(), 0);
            (self.FcConfigSubstitute)(none, pattern, 0);
            (self.FcDefaultSubstitute)(pattern);
            let mut result = 0;
            let font = (self.FcFontMatch)(none, pattern, &mut result);
            let mut found = None;
            if !font.0.is_null() {
                let mut file = std::ptr::null();
                let mut index = 0;
                (self.FcPatternGetInteger)(font, c"index".as_ptr(), 0, &mut index);
                if (self.FcPatternGetString)(font, c"file".as_ptr(), 0, &mut file) == 0 && !file.is_null() {
                    use std::os::unix::ffi::OsStrExt;
                    let path = std::ffi::OsStr::from_bytes(CStr::from_ptr(file).to_bytes()).into();
                    // the high half names an instance of a variable font; its weight is set by hand instead
                    found = Some(Found { path, index: index as u32 & 0xffff });
                }
                (self.FcPatternDestroy)(font);
            }
            (self.FcPatternDestroy)(pattern);
            (self.FcCharSetDestroy)(set);
            found
        }
    }
}
