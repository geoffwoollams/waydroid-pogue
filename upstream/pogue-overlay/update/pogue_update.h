/* `NAME update`: puts the newest release of a runner in the place of the one that was started. Only when the player asks for it;
 * nothing here runs, looks or connects otherwise.
 *
 *     if (argc == 2 && !strcmp(argv[1], "update"))
 *         return pogue_update(&(PogueUpdate){.name = "xbox-pogue", .version = XBOX_POGUE_VERSION});
 *
 * The release is that of github.com/geoffwoollams/NAME: its NAME-x86_64.tar.xz (or -aarch64) and its SHA256SUMS. A release is
 * called by a number that only grows, after the last "-pogue" of its name: xbox-pogue3, 12.0-rc3-pogue21.
 *
 * It is unpacked and tried beside the program's folder, and the two folders change places in one step, so that the old one or
 * the new one is there, and whole, whatever happens. The folder has to hold what came with the release and nothing else:
 * one with other files in it is left as it is, as are Pogue's own copy, one from the system's packages, and one that is running.
 * What came with it is what has the time 0, as everything in a release has; or what `list` names.
 *
 * If the release's SHA256SUMS names small files with what changed since the one before it (NAME-x86_64.from-TAG.delta), and has the
 * checksum of what is in the .tar.xz (#contents SHA256-OF-THE-FILE SHA256-OF-ITS-CONTENTS), the new one is made with those from the
 * files that are here. All of it is downloaded if that can't be done.
 *
 * It needs curl or wget, tar, xz and sha256sum on the computer, which know its certificates and proxies. Messages are English, on
 * stderr. Linux only.
 * pogue_update.c includes zstddeclib.c, which has to be beside it and isn't compiled by itself. LGPL-3.0-or-later. */
#ifndef POGUE_UPDATE_H
#define POGUE_UPDATE_H

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PogueUpdate {
    const char *name;     /* the runner and its repository */
    const char *version;  /* the release this program is of */
    const char *program;  /* where in a release this program is; null: NAME, at the top */
    const char *ask;      /* the argument that has it print its release's name, among other words or not; null: version */
    const char *sums;     /* the release's file with checksums; null: SHA256SUMS */
    const char *list;     /* for a release whose files have other times: its file that names them all, one a line; or null */
} PogueUpdate;

/* Returns the exit status: 0 if the newest one is in place now, also if it was before, and 1 if nothing was changed.
 * It is for a program that ends then: it takes over SIGINT, SIGTERM and SIGHUP. */
int pogue_update(const PogueUpdate *update);

#ifdef __cplusplus
}
#endif

#endif
