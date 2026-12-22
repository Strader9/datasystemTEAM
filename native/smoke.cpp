#include "Scale.hpp"
#include <iostream>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    scale::Database db(argv[1]);
    const std::string text = "引号 \" \\ ? '\n; DELETE FROM items";
    auto insert = db.request("INSERT INTO items VALUES(?,?)", {std::int64_t(-7), text});
    if (insert.find("\"ok\":true") == std::string::npos) return 1;
    auto out = db.request("SELECT id FROM items WHERE name=?", {text});
    std::cout << out << '\n';
    return out.find("[[-7]]") == std::string::npos;
}
