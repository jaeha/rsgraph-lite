/* cargo build --release -p rsgraph-capi
 * cc tools/rsgraph-capi/examples-c/hello.c -Itools/rsgraph-capi/include \
 *    -Ltarget/release -lrsgraph_c -Wl,-rpath,target/release -o target/hello
 */
#include "rsgraph.h"
#include <stdio.h>

static int run(rsgraph *db, const char *cypher, const char *params) {
    char *result = NULL, *error = NULL;
    int rc = rsgraph_exec(db, cypher, params, &result, &error);
    puts(rc == RSGRAPH_OK ? result : error);
    rsgraph_free(result);
    rsgraph_free(error);
    return rc;
}

int main(void) {
    rsgraph *db;
    char *error;
    if (rsgraph_open(NULL, &db, &error) != RSGRAPH_OK) {
        puts(error);
        rsgraph_free(error);
        return 1;
    }
    run(db, "CREATE (:Person {name: $name})-[:KNOWS]->(:Person {name: 'Grace'})", "{\"name\": \"Ada\"}");
    run(db, "MATCH p = (a)-[r]->(b) RETURN a, r, b.name", NULL);
    int failed = run(db, "MATCH (n RETURN n", NULL);
    rsgraph_close(db);
    return failed == RSGRAPH_ERROR ? 0 : 1;
}
