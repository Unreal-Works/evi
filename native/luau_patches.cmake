# Small changes to Luau that make `evi analyze` faster. The build uses patched copies, and
# the submodule stays as it is.

set(luau_dir "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/luau")
set(luau_patched_dir "${CMAKE_CURRENT_BINARY_DIR}/luau-patched")
set(luau_patched_files)

function(patch_luau file from to)
    get_property(source GLOBAL PROPERTY "luau_patched_${file}")
    if(NOT source)
        file(READ "${luau_dir}/${file}" source)
        string(REPLACE "\r" "" source "${source}")
    endif()
    string(FIND "${source}" "${from}" at)
    if(at EQUAL -1)
        message(FATAL_ERROR "Luau's ${file} has changed, check whether it still needs its patch")
    endif()
    string(REPLACE "${from}" "${to}" source "${source}")
    set_property(GLOBAL PROPERTY "luau_patched_${file}" "${source}")
    list(APPEND luau_patched_files "${file}")
    set(luau_patched_files "${luau_patched_files}" PARENT_SCOPE)
endfunction()

# For each type that a module exports, Luau goes over all the types that it has cloned for
# it so far. With the thousands in Roblox's definitions, that takes most of a second at
# every start.
#
# Types that already have a clone don't need another visit.
patch_luau(Analysis/src/Module.cpp
"        if (ty->owningArena != module->internalTypes.get())
            return true;

        return false;"
"        return ty->owningArena != module->internalTypes.get() || newTypes.contains(ty);")
patch_luau(Analysis/src/Module.cpp
"        if (tp->owningArena != module->internalTypes.get())
            return true;

        return false;"
"        return tp->owningArena != module->internalTypes.get() || newPacks.contains(tp);")

# Only the new clones still point to types that weren't cloned.
patch_luau(Analysis/src/Module.cpp
"    TypeId cloneType(TypeId ty)
"
"    std::vector<TypeId> freshTypes;
    std::vector<TypePackId> freshPacks;

    void foundDirty(TypeId ty) override
    {
        size_t count = newTypes.size();
        Substitution::foundDirty(ty);
        if (newTypes.size() != count)
            freshTypes.push_back(newTypes[log->follow(ty)]);
    }

    void foundDirty(TypePackId tp) override
    {
        size_t count = newPacks.size();
        Substitution::foundDirty(tp);
        if (newPacks.size() != count)
            freshPacks.push_back(newPacks[log->follow(tp)]);
    }

    template<typename TID>
    std::optional<TID> substitute(TID id)
    {
        id = log->follow(id);
        clearTarjan(log);
        if (findDirty(id) != TarjanResult::Ok)
            return std::nullopt;

        for (TypeId ty : std::exchange(freshTypes, {}))
        {
            if (!replacedTypes.contains(ty))
            {
                replaceChildren(ty);
                replacedTypes.insert(ty);
            }
        }
        for (TypePackId tp : std::exchange(freshPacks, {}))
        {
            if (!replacedTypePacks.contains(tp))
            {
                replaceChildren(tp);
                replacedTypePacks.insert(tp);
            }
        }
        return replace(id);
    }

    TypeId cloneType(TypeId ty)
")

# Modules are checked on several threads, and each type needs a number of its own.
patch_luau(Analysis/src/Unifiable.cpp
"static int nextIndex = 0;"
"static std::atomic<int> nextIndex = 0;")
patch_luau(Analysis/src/Unifiable.cpp
"#include \"Luau/TypePack.h\"
"
"#include \"Luau/TypePack.h\"

#include <atomic>
")
patch_luau(Analysis/src/Unifiable.cpp
"    : index(++nextIndex)"
"    : index(freshIndex())")
patch_luau(Analysis/src/Type.cpp
"    , index(++nextIndex)"
"    , index(Unifiable::freshIndex())")
patch_luau(Analysis/src/TypePack.cpp
"    : index(++nextIndex)"
"    : index(Unifiable::freshIndex())")

list(REMOVE_DUPLICATES luau_patched_files)
get_target_property(luau_sources Luau.Analysis SOURCES)
foreach(file IN LISTS luau_patched_files)
    list(FIND luau_sources "${file}" at)
    if(at EQUAL -1)
        message(FATAL_ERROR "Luau.Analysis no longer has ${file}")
    endif()
    get_property(source GLOBAL PROPERTY "luau_patched_${file}")
    file(CONFIGURE OUTPUT "${luau_patched_dir}/${file}" CONTENT "${source}" @ONLY)
    list(TRANSFORM luau_sources REPLACE "^${file}$" "${luau_patched_dir}/${file}")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${luau_dir}/${file}")
endforeach()
set_property(TARGET Luau.Analysis PROPERTY SOURCES "${luau_sources}")
