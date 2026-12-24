// Finds how a module uses globals, so that `evi test` can tell which ones Jest's
// sandbox has to replace in it.

#include "Luau/Ast.h"
#include "Luau/Parser.h"

#include <cstddef>
#include <cstdint>

extern "C"
{
    enum EviLuauGlobalUse : std::uint32_t
    {
        // `name` is read as a value.
        EviLuauGlobalRead = 0,
        // Only the member `name` of the global before it is read.
        EviLuauGlobalMember = 1,
        // `name` is assigned to.
        EviLuauGlobalWrite = 2,
        // The module itself uses `...`.
        EviLuauModuleVarargs = 3,
        // The source can't be parsed.
        EviLuauGlobalsError = 4,
    };

    // `member` is only set for EviLuauGlobalMember.
    typedef void (*EviLuauGlobalCallback)(void* context, EviLuauGlobalUse use, const char* name, const char* member);
}

namespace
{

using namespace Luau;

class GlobalCollector : public AstVisitor
{
public:
    GlobalCollector(void* context, EviLuauGlobalCallback callback)
        : context(context)
        , callback(callback)
    {
    }

    bool visit(AstExprGlobal* node) override
    {
        callback(context, EviLuauGlobalRead, node->name.value, nullptr);
        return true;
    }

    bool visit(AstExprIndexName* node) override
    {
        AstExprGlobal* global = node->expr->as<AstExprGlobal>();
        if (!global)
            return true;
        callback(context, EviLuauGlobalMember, global->name.value, node->index.value);
        return false;
    }

    bool visit(AstExprVarargs* node) override
    {
        if (functionDepth == 0)
            callback(context, EviLuauModuleVarargs, "...", nullptr);
        return true;
    }

    bool visit(AstExprFunction* node) override
    {
        ++functionDepth;
        node->body->visit(this);
        --functionDepth;
        return false;
    }

    bool visit(AstStatAssign* node) override
    {
        for (AstExpr* target : node->vars)
            assign(target);
        return true;
    }

    bool visit(AstStatCompoundAssign* node) override
    {
        assign(node->var);
        return true;
    }

    bool visit(AstStatFunction* node) override
    {
        assign(node->name);
        return true;
    }

private:
    void assign(AstExpr* target)
    {
        if (AstExprGlobal* global = target->as<AstExprGlobal>())
            callback(context, EviLuauGlobalWrite, global->name.value, nullptr);
        else if (AstExprIndexName* index = target->as<AstExprIndexName>())
            // Changes the global's table, which takes more than one member of it.
            if (AstExprGlobal* global = index->expr->as<AstExprGlobal>())
                callback(context, EviLuauGlobalRead, global->name.value, nullptr);
    }

    void* context;
    EviLuauGlobalCallback callback;
    unsigned functionDepth = 0;
};

} // namespace

// Reports every use of a global in `source` to `callback`.
extern "C" void evi_luau_globals(const char* source, std::size_t length, void* context, EviLuauGlobalCallback callback)
{
    Allocator allocator;
    AstNameTable names(allocator);
    ParseResult result = Parser::parse(source, length, names, allocator);
    if (!result.errors.empty())
    {
        callback(context, EviLuauGlobalsError, "", nullptr);
        return;
    }
    GlobalCollector collector{context, callback};
    result.root->visit(&collector);
}
