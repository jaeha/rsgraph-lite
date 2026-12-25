/* rsgraph: embedded property-graph database. C interface.
 *
 * All text is UTF-8. A handle may be shared between threads, but must not be used after
 * rsgraph_close. Strings handed out by the library are released with rsgraph_free.
 */
#ifndef RSGRAPH_H
#define RSGRAPH_H

#ifdef __cplusplus
extern "C" {
#endif

typedef struct rsgraph rsgraph;

#define RSGRAPH_OK 0
#define RSGRAPH_ERROR 1

/* Opens or creates a database file. A NULL path opens a temporary in-memory database.
 * On failure *db is NULL and, if error is not NULL, *error receives a message. */
int rsgraph_open(const char *path, rsgraph **db, char **error);

/* Runs one Cypher statement.
 *   params_json  a JSON object with values for $name parameters, or NULL
 *   result_json  if not NULL, receives
 *                {"columns": [...], "rows": [[...]], "counters": {...}}
 *                Nodes appear as {"id", "labels", "properties"}, relationships as
 *                {"id", "type", "start", "end", "properties"}, paths as {"nodes", "relationships"}.
 *   error        if not NULL, receives a message on failure */
int rsgraph_exec(rsgraph *db, const char *cypher, const char *params_json, char **result_json,
                 char **error);

/* Stops running queries; may be called from another thread. */
void rsgraph_interrupt(rsgraph *db);

void rsgraph_free(char *string);
void rsgraph_close(rsgraph *db);

#ifdef __cplusplus
}
#endif
#endif
