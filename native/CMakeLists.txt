cmake_minimum_required(VERSION 3.19)
project(evi_luau_lsp LANGUAGES CXX C)

set(LUAU_BUILD_CLI OFF CACHE BOOL "" FORCE)
set(LUAU_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(LUAU_WERROR OFF CACHE BOOL "" FORCE)
set(LSP_WERROR OFF CACHE BOOL "" FORCE)
set(LSP_BUILD_WITH_SENTRY OFF CACHE BOOL "" FORCE)

# The Luau in here also runs evi's plugins, through mlua. These are what mlua builds
# Luau with, and have to be the same for everything that uses it.
add_compile_definitions(
    "LUA_API=extern \"C\""
    "LUACODE_API=extern \"C\""
    "LUACODEGEN_API=extern \"C\""
    "LUAJITINLINER_API=extern \"C\""
    LUAI_MAXCSTACK=1000000
)

add_subdirectory(
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp"
    "${CMAKE_CURRENT_BINARY_DIR}/luau-lsp"
)

include(faster_definitions.cmake)

add_library(evi_luau_lsp STATIC
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/src/main.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/allocator.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/luau_lsp_shim.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/luau_analyze.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/luau_coverage.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/luau_globals.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/mlua_extra.cpp"
)

target_compile_features(evi_luau_lsp PUBLIC cxx_std_17)
target_compile_definitions(evi_luau_lsp PRIVATE
    LSP_VERSION="1.71.0"
    LSP_NAME="Luau"
)
target_include_directories(evi_luau_lsp PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/src/include"
)
target_include_directories(evi_luau_lsp SYSTEM PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/extern/json/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/extern/glob/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/extern/argparse/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/extern/toml/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/extern/ryml/include"
)

# Rename main so luau-lsp can run in-process without colliding with evi's entry point.
# On Windows it reads the arguments of the whole process, so that gets renamed too.
set_source_files_properties(
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/src/main.cpp"
    PROPERTIES COMPILE_DEFINITIONS "main=evi_luau_lsp_cxx_main;getUtf8CommandLineArgs=evi_luau_lsp_args"
)

target_include_directories(evi_luau_lsp PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/luau/VM/src"
)
target_link_libraries(evi_luau_lsp PRIVATE
    Luau.LanguageServer
    Luau.Analysis
    Luau.Ast
    Luau.Require
    Luau.Inliner
    Luau.VM
)
