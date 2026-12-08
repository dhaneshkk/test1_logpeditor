/* cc -O2 scored_demo.c -I../../include <target>/release/libiogp_runtime.a -lpthread -ldl -lm -o scored_demo
 * ./scored_demo config.json scored.json
 * A worker on the rig floor; a PPC-style classifier answers "harness / no_harness / unknown" each
 * frame. Until t = 1.0 s it sees a harness, then "no_harness" with p = 0.85. LSR9 needs 3 s. */
#include "iogp_runtime.h"
#include <stdio.h>
#include <stdlib.h>

static char *slurp(const char *p) {
    FILE *f = fopen(p, "rb"); if (!f) { perror(p); exit(2); }
    fseek(f, 0, SEEK_END); long n = ftell(f); fseek(f, 0, SEEK_SET);
    char *s = malloc(n + 1); if (fread(s, 1, n, f) != (size_t)n) exit(2); s[n] = 0; fclose(f); return s;
}

int main(int argc, char **argv) {
    char *err = NULL;
    char *cfg = slurp(argc > 1 ? argv[1] : "config.json");
    char *scored = slurp(argc > 2 ? argv[2] : "scored.json");
    iogp_engine *e = iogp_engine_new_scored(cfg, scored, &err);
    if (!e) { fprintf(stderr, "config: %s\n", err); iogp_string_free(err); return 1; }

    const char *choices[] = {"harness", "no_harness", "unknown"};
    int raised = 0;
    for (int i = 0; i < 80; i++) {
        double t = i / 10.0;
        iogp_frame_begin(e, t, "CAM-03");
        iogp_frame_object(e, "Rig-Floor-East", IOGP_ZONE, "height-zone", NULL);
        iogp_frame_object(e, "7", IOGP_CLASS, "person", NULL);          /* subject automatically */
        iogp_frame_fact(e, "in", "7", "Rig-Floor-East");
        double seen[] = {0.90, 0.07, 0.03}, missing[] = {0.12, 0.85, 0.03};
        iogp_scored_answer(e, "7", "harness", choices, t < 1.0 ? seen : missing, 3, "ppc-v3");
        int n = iogp_frame_end(e);
        if (iogp_scored_issue_count(e)) fprintf(stderr, "rejected: %s\n", iogp_scored_issues_json(e));
        for (int k = 0; k < n; k++) {
            iogp_event ev; iogp_event_get(e, k, &ev);
            if (ev.kind == IOGP_RAISED && ev.rule[0] == 'L' && ev.rule[3] == '9' && !ev.rule[4]) {
                raised++;
                printf("t=%.1f  %s\n", t, iogp_event_json(e, k));
            }
        }
    }

    /* tune LSR9 on a (tiny) labelled review set and apply it */
    const char *labelled =
        "[{\"scores\":{\"no_harness\":0.9,\"harness\":0.1},\"alert\":true},"
        " {\"scores\":{\"no_harness\":0.7,\"harness\":0.3},\"alert\":true},"
        " {\"scores\":{\"no_harness\":0.65,\"harness\":0.35},\"alert\":false},"
        " {\"scores\":{\"no_harness\":0.2,\"harness\":0.8},\"alert\":false}]";
    const char *tuned = iogp_scored_tune_json(e, "LSR9", "harness", labelled, 1);
    if (!tuned) { fprintf(stderr, "tune: %s\n", iogp_last_error(e)); return 1; }
    printf("tuned: %s\n", tuned);
    iogp_engine_free(e);
    free(cfg); free(scored);
    return raised == 1 ? 0 : 1;
}
