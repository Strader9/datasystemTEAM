#pragma once
#include "Scale.h"
#include <cstdint>
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>
#include <variant>
#include <vector>

namespace scale {
using Parameter = std::variant<std::int64_t, std::string>;

// Own the native response until its UTF-8 JSON has been copied.
class Database {
    std::string dir;
    static std::string response(char *raw) {
        std::unique_ptr<char, decltype(&scale_free)> owned(raw, scale_free);
        if (!raw) throw std::runtime_error("empty Scale response");
        return raw;
    }
    static std::string quote(const std::string &value) {
        static constexpr char hex[] = "0123456789abcdef";
        std::string out = "\"";
        for (unsigned char c : value) {
            if (c < 32) {
                out += "\\u00";
                out += hex[c >> 4];
                out += hex[c & 15];
            } else {
                if (c == '"' || c == '\\') out += '\\';
                out += static_cast<char>(c);
            }
        }
        return out + '"';
    }
public:
    explicit Database(std::string directory) : dir(std::move(directory)) {
        if (dir.empty() || dir.find('\0') != std::string::npos)
            throw std::invalid_argument("invalid database directory");
    }
    std::string execute(const std::string &sql) const {
        if (sql.find('\0') != std::string::npos) throw std::invalid_argument("NUL in SQL");
        return response(scale_sql(dir.c_str(), sql.c_str()));
    }
    std::string request(const std::string &sql, const std::vector<Parameter> &params = {}) const {
        std::string data = "{\"sql\":" + quote(sql) + ",\"params\":[";
        for (std::size_t i = 0; i < params.size(); ++i) {
            if (i) data += ',';
            if (const auto *n = std::get_if<std::int64_t>(&params[i])) data += std::to_string(*n);
            else data += quote(std::get<std::string>(params[i]));
        }
        data += "]}";
        return response(scale_request(dir.c_str(), data.c_str()));
    }
};
} // namespace scale
