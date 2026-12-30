/* A runner for tests/update.py: VERSION is its release, and PROGRAM where it is in that. */
#include "../update/pogue_update.h"

#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "version")) return puts("try-pogue " VERSION " (made up)") < 0;
    if (argc == 2 && !strcmp(argv[1], "play")) return pause();
    if (argc == 2 && !strcmp(argv[1], "update")) return pogue_update(&(PogueUpdate){.name = "try-pogue", .version = VERSION, .program = PROGRAM, .list = "files"});
    return 2;
}
