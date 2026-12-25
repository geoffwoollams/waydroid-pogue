# What image/nvidia/build.sh compiles in: one state of Arch Linux's packages, and one Rust.
FROM archlinux@sha256:fe6972d4dc1f660c0c10f4c41b2de8986bab89e7e2955378f8beadb8ebcd7433

ARG ARCH_SNAPSHOT=2026/10/15
ARG RUST_VERSION=1.99.1
ENV LANG=C.UTF-8 LC_ALL=C.UTF-8
RUN echo "Server = https://archive.archlinux.org/repos/${ARCH_SNAPSHOT}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist \
    && printf '[multilib]\nInclude = /etc/pacman.d/mirrorlist\n' >> /etc/pacman.conf \
    && pacman -Syyuu --noconfirm \
    && pacman -S --noconfirm --needed \
        base-devel git curl unzip zip zstd xz libarchive e2fsprogs binutils which file rsync \
        python python-mako python-packaging python-yaml python-pyelftools python-setuptools \
        meson ninja cmake pkgconf bison flex gperf ccache \
        clang llvm llvm-libs lld glslang spirv-tools spirv-headers vulkan-headers vulkan-icd-loader \
        libdrm lib32-libdrm lib32-glibc lib32-gcc-libs expat zlib libelf libxml2 openssl jsoncpp \
        mesa libglvnd \
        rustup \
    && pacman -Scc --noconfirm
ENV RUSTUP_HOME=/opt/rustup
RUN rustup toolchain install "$RUST_VERSION" --profile minimal --component rustfmt,clippy,rust-src \
        --target x86_64-linux-android --target i686-linux-android --target x86_64-unknown-linux-gnu \
    && rustup default "$RUST_VERSION" && chmod -R a+rX /opt/rustup && rustc --version && cargo --version
RUN ln -s /build/prolapse/build/android-work/ndk/android-ndk-r29 /opt/android-ndk
