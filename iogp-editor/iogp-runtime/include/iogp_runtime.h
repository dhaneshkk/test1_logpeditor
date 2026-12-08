/* iogp_runtime.h — inference-time evaluator for IOGP alert rules (config.json from iogp-editor).
 *
 * SPDX-License-Identifier: MIT
 *
 * Link with libiogp_runtime.a (static) or libiogp_runtime.so (dynamic); on Linux add -lpthread -ldl -lm.
 * One engine per camera stream. An engine may move between threads but must not be used by two
 * threads at once. All strings are UTF-8 and NUL-terminated.
 *
 *   iogp_engine *e = iogp_engine_new(config_json_text, &err);
 *   for each frame:
 *     iogp_frame_begin(e, t_seconds, "CAM-03");
 *     iogp_frame_object(e, "7",  IOGP_CLASS, "person", NULL);
 *     iogp_frame_object(e, "z1", IOGP_ZONE,  "height-zone", NULL);
 *     iogp_frame_fact(e, "in", "7", "z1");
 *     int n = iogp_frame_end(e);
 *     for (int i = 0; i < n; i++) { iogp_event ev; iogp_event_get(e, i, &ev); ... }
 *   iogp_engine_free(e);
 *
 * Event strings stay valid until the next iogp_frame_end / iogp_step_json on the same engine.
 *
 * Scored-choice evidence (classifier answers such as "harness / no_harness / unknown" per track):
 *
 *   iogp_engine *e = iogp_engine_new_scored(config_json_text, scored_json_text, &err);
 *   for each frame:
 *     iogp_frame_begin(e, t, "CAM-03");
 *     iogp_frame_object(e, "7", IOGP_CLASS, "person", NULL);   // persons become subjects automatically
 *     ...detector objects and facts as usual...
 *     const char *ch[] = {"harness", "no_harness", "unknown"}; double p[] = {0.18, 0.79, 0.03};
 *     iogp_scored_answer(e, "7", "harness", ch, p, 3, "ppc-v3");
 *     int n = iogp_frame_end(e);                                // answers are applied here
 *     for (int i = 0; i < n; i++) publish(iogp_event_json(e, i)); // vg360-event/v1 with evidence
 *
 * A subject with no answer in a frame is an abstention: the last confident decision holds for
 * hold_seconds, then the question's on_abstain policy applies (see the crate README).
 */
#ifndef IOGP_RUNTIME_H
#define IOGP_RUNTIME_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct IogpEngine iogp_engine;

enum { IOGP_CLASS = 0, IOGP_ZONE = 1, IOGP_SIGNAL = 2 };
enum { IOGP_RAISED = 1, IOGP_CLEARED = 2 };

typedef struct {
    int kind;              /* IOGP_RAISED or IOGP_CLEARED */
    const char *rule;      /* rule id, e.g. "LSR9" */
    const char *alert;     /* e.g. "working-at-height-alert" */
    uint8_t lsr;           /* IOGP Life-Saving Rule number 1..9 */
    const char *severity;  /* "critical" | "high" | "medium" | "low" | "" */
    const char *subject;   /* object id (e.g. track id), zone id, or "scene" */
    double t;              /* frame time */
    const char *proof;     /* why: rule + conditions that held, '\n'-separated ("" when cleared) */
} iogp_event;

/* Create from config.json text. NULL on failure; *err (if err != NULL) then holds a message to free with iogp_string_free. */
iogp_engine *iogp_engine_new(const char *config_json, char **err);
void iogp_engine_free(iogp_engine *e);
void iogp_string_free(char *s);

/* Zero-copy frame builder. camera may be NULL. Return 0 on success, -1 on bad arguments. */
void iogp_frame_begin(iogp_engine *e, double t, const char *camera);
int  iogp_frame_object(iogp_engine *e, const char *id, int kind, const char *type, const char *camera);
int  iogp_frame_fact(iogp_engine *e, const char *rel, const char *a, const char *b);
/* Evaluate the frame: number of events, or -1. */
int  iogp_frame_end(iogp_engine *e);
int  iogp_event_get(const iogp_engine *e, size_t i, iogp_event *out);

/* Convenience: frame as JSON {"t":..,"camera":..,"objects":[{"id","class"|"zone"|"signal","camera"?}],"facts":[[rel,a,b]]};
 * returns the events as a JSON array, or NULL (see iogp_last_error). */
const char *iogp_step_json(iogp_engine *e, const char *frame_json);
const char *iogp_last_error(const iogp_engine *e);
size_t iogp_active_count(const iogp_engine *e);

/* Event i of the last frame as a vg360-event/v1 JSON record (proof + scored evidence; evidence is
 * empty for engines made with iogp_engine_new). NULL if out of range. Valid until the next
 * iogp_frame_end / iogp_step_json. Works for both kinds of engine. */
const char *iogp_event_json(iogp_engine *e, size_t i);

/* ── scored-choice evidence ─────────────────────────────────────────────────────────────── */

/* Create an engine whose bound rules take classifier answers. scored_json: schema vg360-scored/v1.
 * NULL on failure; *err as for iogp_engine_new. iogp_step_json on such an engine also accepts
 * "scores":[{track,question,scores,model?}] and "subjects":[ids] in the frame JSON. */
iogp_engine *iogp_engine_new_scored(const char *config_json, const char *scored_json, char **err);

/* Classes whose IOGP_CLASS objects become subjects automatically, comma-separated (default
 * "person"; "" = none). Returns 0, or -1 if the engine is not scored. */
int iogp_scored_subject_classes(iogp_engine *e, const char *classes_csv);
/* Declare an extra subject track for the current frame. Returns 0 or -1. */
int iogp_scored_subject(iogp_engine *e, const char *track);

/* One answer for the current frame: n choices and their non-negative scores (normalised
 * internally). model may be NULL. Applied at iogp_frame_end. Returns 0 or -1 (bad arguments). */
int iogp_scored_answer(iogp_engine *e, const char *track, const char *question,
                       const char *const *choices, const double *scores, size_t n, const char *model);
/* Same as JSON: one object or an array of {"track","question","scores":{choice:p},"model"?}.
 * Returns the number added, or -1 (see iogp_last_error). */
int iogp_scored_answers_json(iogp_engine *e, const char *json);

/* Answers rejected in the last frame (NaN, unknown choice, zero sum); they count as abstentions. */
size_t      iogp_scored_issue_count(const iogp_engine *e);
const char *iogp_scored_issues_json(iogp_engine *e);   /* [{"track","question","reason"}], NULL if not scored */

/* Thresholds, in basis points (0..10000; 10001 = never alert). Return 0 or -1 (see iogp_last_error). */
int         iogp_scored_set_tau(iogp_engine *e, const char *rule, const char *question, uint16_t tau_bp);
int         iogp_scored_load_thresholds(iogp_engine *e, const char *thresholds_json);
const char *iogp_scored_thresholds_json(iogp_engine *e);   /* vg360-scored-thresholds/v1, NULL if not scored */

/* Tune (rule, question) for MCC on labelled answers [{"scores":{...},"alert":true|false}, ...]
 * ("alert" = the rule's alert side is the truth, e.g. no harness). Returns the tuning result as
 * JSON (tau_bp, mcc, tp, fp, fn, tn, abstained, rejected, n, tuned); if apply != 0 and tuned,
 * the threshold is set. NULL on error (see iogp_last_error). */
const char *iogp_scored_tune_json(iogp_engine *e, const char *rule, const char *question,
                                  const char *labelled_json, int apply);

/* Strings returned by iogp_scored_*_json and iogp_scored_tune_json stay valid until the next call
 * of the same family on the same engine. */

#ifdef __cplusplus
}
#endif
#endif
