# Luau goes over all types so far for each type that a module exports. With the thousands
# in Roblox's definitions, that takes most of a second at every start.
set(luau_module "${CMAKE_CURRENT_SOURCE_DIR}/../vendor/luau-lsp/luau/Analysis/src/Module.cpp")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${luau_module}")
file(READ "${luau_module}" luau_module_source)
string(REPLACE "\r" "" luau_module_source "${luau_module_source}")

function(patch_luau_module from to)
    string(FIND "${luau_module_source}" "${from}" at)
    if(at EQUAL -1)
        message(FATAL_ERROR "Module.cpp of Luau has changed, check whether it still needs a patch")
    endif()
    string(REPLACE "${from}" "${to}" patched "${luau_module_source}")
    set(luau_module_source "${patched}" PARENT_SCOPE)
endfunction()

# Types that already have a clone don't need another visit.
patch_luau_module(
"        if (ty->owningArena != module->internalTypes.get())
            return true;

        return false;"
"        return ty->owningArena != module->internalTypes.get() || newTypes.contains(ty);")
patch_luau_module(
"        if (tp->owningArena != module->internalTypes.get())
            return true;

        return false;"
"        return tp->owningArena != module->internalTypes.get() || newPacks.contains(tp);")

# Only the new clones still point to types that weren't cloned.
patch_luau_module(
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

file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/Module.cpp" CONTENT "${luau_module_source}" @ONLY)
get_target_property(luau_analysis_sources Luau.Analysis SOURCES)
list(TRANSFORM luau_analysis_sources
    REPLACE "^Analysis/src/Module\\.cpp$" "${CMAKE_CURRENT_BINARY_DIR}/Module.cpp")
set_property(TARGET Luau.Analysis PROPERTY SOURCES "${luau_analysis_sources}")
