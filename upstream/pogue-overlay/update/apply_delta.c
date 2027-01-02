/* What a runner does with a delta, by itself: release_deltas.py and the tests try deltas with it.
 *     apply_delta find LIST STEM OWN NEWEST SUM             the release that NEWEST's delta in the checksums LIST is from, its checksum, and
 *                                                           that of what is in the .xz with the checksum SUM, or "-"
 *     apply_delta FROM TO FOLDER BEFORE MADE DELTA...       each is applied to the program's folder, or to the archive BEFORE if that isn't
 *                                                           "-", and makes MADE.NUMBER. A line for each: "made", or why it can't be used */
#include "pogue_update.c"

/* A list of downloads as it is in the signed list: between quotes, each line's end written as \n. Null if it can't be. */
static char *as_signed(const char *file)
{
    FILE *f = fopen(file, "re");
    size_t size = 0, room = 1 << 20;
    char *text = malloc(2 * room + 3);
    int c;
    if (text) text[size++] = '"';
    while (f && text && size < 2 * room && (c = getc(f)) != EOF) {
        if (c == 0 || c == '\\' || c == '"' || c == '\r' || c == '\t') { free(text), text = NULL; break; }
        if (c == '\n') text[size++] = '\\', c = 'n';
        text[size++] = (char)c;
    }
    if (f) fclose(f);
    if (text) text[size++] = '"', text[size] = 0;
    return text;
}

int main(int argc, char **argv)
{
    char why[WHY], made[PATH_MAX], sum[65];
    Step step;
    if (argc == 7 && !strcmp(argv[1], "find")) {
        put(step.to, TAG, "%s", argv[5]);
        char *list = as_signed(argv[2]);
        if (find_step(argv[2], argv[3], argv[4], &step)) printf("%s %s %s\n", step.from, step.sum, list && contents(list, argv[6], sum) ? sum : "-");
        free(list);
        return 0;
    }
    if (argc < 7) return 2;
    Work w = {.name = "apply_delta", .quiet = why};
    put(step.from, TAG, "%s", argv[1]);
    put(step.to, TAG, "%s", argv[2]);
    put(w.folder, sizeof w.folder, "%s", argv[3]);
    const char *before = strcmp(argv[4], "-") ? argv[4] : NULL;
    for (int i = 6; i < argc; i++) {
        struct stat s;
        long size = before && !stat(before, &s) ? s.st_size : 0;
        /* (as if the step before had told it the right checksum, if the head has one) */
        char head[1024] = "", *old;
        FILE *f = fopen(argv[i], "re");
        sum[0] = 0;
        if (f && fread(head, 1, sizeof head - 1, f) && (old = strstr(head, "\nold "))) sscanf(old, "\nold %*d %64s", sum);
        if (f) fclose(f);
        why[0] = 0;
        put(made, sizeof made, "%s.%d", argv[5], i - 6);
        bool good = apply(&w, &step, argv[i], before, made, sum, &size);
        puts(good ? "made" : why);
        if (!good) unlink(made);
    }
    return 0;
}
