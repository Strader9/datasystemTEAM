#ifndef DATASYSTEM_SCALE_H
#define DATASYSTEM_SCALE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Pass NUL-terminated UTF-8. One statement per call. The result is JSON.
 * Do not release it with the system allocator. Use scale_free exactly once. */
char *scale_sql(const char *directory, const char *sql);
/* All statements must be DML. One transaction is used for the batch. */
char *scale_batch(const char *directory, const char *sql);
/* One SELECT, fresh snapshot, zero-based offset, 1..500 rows, typed JSON. */
char *scale_page(const char *directory, const char *sql, uint64_t offset, uint32_t limit);
/* JSON object with sql, params and optional paging controls. */
char *scale_request(const char *directory, const char *request_json);
/* probe=1 tests the existing directory using temporary files. */
char *scale_capabilities(const char *directory, uint8_t probe);
void scale_free(char *response);
#ifdef __cplusplus
}
#endif
#endif
