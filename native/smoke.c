#include "Scale.h"
#include <stdio.h>
#include <string.h>

static int check(const char *dir, const char *sql, const char *expected) {
    char *response = scale_sql(dir, sql);
    if (!response) return 0;
    puts(response);
    int ok = strstr(response, "\"ok\":true") && strstr(response, expected);
    scale_free(response);
    return ok;
}
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    if (!(check(argv[1], "CREATE TABLE items(id INT PRIMARY KEY, name TEXT)", "OK")
        && check(argv[1], "INSERT INTO items VALUES(1,'苹果')", "INSERT 1")
        && check(argv[1], "SELECT name FROM items WHERE id=1", "苹果"))) return 1;
    char *batch = scale_batch(argv[1], "INSERT INTO items VALUES(2,'梨'); UPDATE items SET name='青苹果' WHERE id=1");
    int ok = batch && strstr(batch, "\"ok\":true");
    scale_free(batch);
    if (!ok) return 1;
    char *page = scale_page(argv[1], "SELECT id,name FROM items ORDER BY id", 1, 1);
    ok = page && strstr(page, "[[2,\"梨\"]]") && strstr(page, "\"total\":2");
    if (page) puts(page);
    scale_free(page);
    if (!ok) return 1;
    char *bound = scale_request(argv[1], "{\"sql\":\"SELECT name FROM items WHERE id=?\",\"params\":[2]}");
    ok = bound && strstr(bound, "[[\"梨\"]]");
    scale_free(bound);
    return !ok;
}
