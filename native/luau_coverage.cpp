// Finds the statements, functions and branches that `evi test --coverage`
// counts, using Luau's own parser.
//
// Ported from the TypeScript collectors of jest-roblox-cli (src/instrument),
// Copyright (c) 2026 Christopher Buss, MIT License. The full notice is in
// src/testing/coverage/LICENSE-jest-roblox-cli.

#include "Luau/Ast.h"
#include "Luau/Common.h"
#include "Luau/Parser.h"

#include <algorithm>
#include <cctype>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

extern "C"
{
    // Zero-based lines and byte columns.
    struct EviLuauPosition
    {
        std::uint32_t line;
        std::uint32_t column;
    };

    enum EviLuauSiteKind : std::uint32_t
    {
        // `begin`..`end` is the statement.
        EviLuauSiteStatement = 0,
        // `begin`..`end` is the function, `body` its first statement, `name` its name.
        EviLuauSiteFunction = 1,
        // Starts a branch of type `name`; the arms that follow belong to it.
        EviLuauSiteBranch = 2,
        // A block arm. `body` is its first statement.
        EviLuauSiteBlockArm = 3,
        // An expression arm.
        EviLuauSiteExprArm = 4,
        // The missing `else` of an `if`. `body` is where one could be written.
        EviLuauSiteImplicitElseArm = 5,
        // A syntax error at `begin`, with its message in `name`.
        EviLuauSiteError = 6,
    };

    struct EviLuauSite
    {
        EviLuauSiteKind kind;
        EviLuauPosition begin;
        EviLuauPosition end;
        EviLuauPosition body;
        const char* name;
        std::size_t nameLen;
    };

    typedef void (*EviLuauSiteCallback)(void* context, const EviLuauSite* site);
}

namespace
{

using namespace Luau;

const Position NoPosition{0, 0};

// `-- cov ignore next|if|else` comments, resolved to the code they remove.
class Ignores
{
public:
    Ignores(AstStatBlock* root, const std::vector<Comment>& comments, std::string_view source)
        : source(source)
    {
        lineOffsets.push_back(0);
        for (std::size_t i = 0; i < source.size(); ++i)
            if (source[i] == '\n')
                lineOffsets.push_back(i + 1);

        std::unordered_map<std::size_t, std::size_t> commentEnds;
        for (const Comment& comment : comments)
            commentEnds[offset(comment.location.begin)] = offset(comment.location.end);

        std::vector<std::pair<std::string_view, std::size_t>> directives;
        for (const Comment& comment : comments)
            if (std::string_view hint = parseHint(comment.location); !hint.empty())
                directives.emplace_back(hint, skipTrivia(offset(comment.location.end), commentEnds));

        if (directives.empty())
            return;

        TargetIndex targets{*this};
        root->visit(&targets);

        for (auto [hint, target] : directives)
        {
            auto it = targets.nodes.find(target);
            if (it == targets.nodes.end())
                continue;

            if (hint == "next")
                regions.push_back(it->second->location);
            else if (AstStatIf* stat = it->second->as<AstStatIf>())
                ignoreArm(stat, hint);
        }
    }

    bool covers(const Location& location) const
    {
        for (const Location& region : regions)
            if (region.encloses(location))
                return true;
        return false;
    }

    bool dropsImplicitElse(AstStatIf* node) const
    {
        return implicitElseDrops.count(node) != 0;
    }

private:
    struct TargetIndex : AstVisitor
    {
        explicit TargetIndex(const Ignores& ignores)
            : ignores(ignores)
        {
        }

        bool visit(AstStatBlock* block) override
        {
            for (AstStat* stat : block->body)
                nodes[ignores.offset(stat->location.begin)] = stat;
            return true;
        }

        bool visit(AstExprFunction* node) override
        {
            nodes[ignores.offset(node->location.begin)] = node;
            return true;
        }

        const Ignores& ignores;
        std::unordered_map<std::size_t, AstNode*> nodes;
    };

    std::size_t offset(const Position& position) const
    {
        if (position.line >= lineOffsets.size())
            return source.size();
        return std::min(lineOffsets[position.line] + position.column, source.size());
    }

    static bool isSpace(char c)
    {
        return c == ' ' || c == '\t' || c == '\n' || c == '\r';
    }

    static std::string_view takeSpace(std::string_view text)
    {
        while (!text.empty() && isSpace(text.front()))
            text.remove_prefix(1);
        return text;
    }

    static bool takeWord(std::string_view& text, std::string_view word)
    {
        if (text.substr(0, word.size()) != word)
            return false;
        std::string_view rest = text.substr(word.size());
        if (rest.empty() || !isSpace(rest.front()))
            return false;
        text = takeSpace(rest);
        return true;
    }

    std::string_view parseHint(const Location& location) const
    {
        std::size_t begin = offset(location.begin);
        std::string_view text = source.substr(begin, offset(location.end) - begin);
        if (text.substr(0, 2) != "--")
            return {};
        text.remove_prefix(2);

        // The opening bracket of a block comment.
        if (!text.empty() && text.front() == '[')
        {
            std::size_t close = text.find_first_not_of('=', 1);
            if (close != std::string_view::npos && text[close] == '[')
                text.remove_prefix(close + 1);
        }

        text = takeSpace(text);
        if (!takeWord(text, "cov") || !takeWord(text, "ignore"))
            return {};

        std::size_t length = 0;
        while (length < text.size() && (std::isalnum(static_cast<unsigned char>(text[length])) || text[length] == '_'))
            ++length;
        std::string_view hint = text.substr(0, length);
        return hint == "next" || hint == "if" || hint == "else" ? hint : std::string_view{};
    }

    std::size_t skipTrivia(std::size_t cursor, const std::unordered_map<std::size_t, std::size_t>& commentEnds) const
    {
        for (;;)
        {
            if (auto it = commentEnds.find(cursor); it != commentEnds.end() && it->second > cursor)
                cursor = it->second;
            else if (cursor < source.size() && isSpace(source[cursor]))
                ++cursor;
            else
                return cursor;
        }
    }

    void ignoreArm(AstStatIf* node, std::string_view hint)
    {
        if (hint == "if")
        {
            regions.push_back(node->thenbody->location);
            return;
        }

        AstStatIf* last = node;
        while (last->elsebody && last->elsebody->is<AstStatIf>())
            last = last->elsebody->as<AstStatIf>();

        if (last->elsebody)
            regions.push_back(last->elsebody->location);
        else
            implicitElseDrops.insert(node);
    }

    std::string_view source;
    std::vector<std::size_t> lineOffsets;
    std::vector<Location> regions;
    std::unordered_set<AstStatIf*> implicitElseDrops;
};

class SiteCollector : public AstVisitor
{
public:
    SiteCollector(const Ignores& ignores, void* context, EviLuauSiteCallback callback)
        : ignores(ignores)
        , context(context)
        , callback(callback)
    {
    }

    bool visit(AstStatBlock* block) override
    {
        for (AstStat* stat : block->body)
            if (isCounted(stat) && !ignores.covers(stat->location))
                emit(EviLuauSiteStatement, stat->location);
        return true;
    }

    // Type functions run during analysis and can't reach the counters.
    bool visit(AstStatTypeFunction*) override
    {
        return false;
    }

    bool visit(AstStatFunction* node) override
    {
        namedFunction(node->location, node->func, exprName(node->name));
        return true;
    }

    bool visit(AstStatLocalFunction* node) override
    {
        namedFunction(node->location, node->func, node->name->name.value);
        return true;
    }

    bool visit(AstExprFunction* node) override
    {
        if (!namedFunctions.count(node) && !ignores.covers(node->location))
            emit(EviLuauSiteFunction, node->location, firstStatement(node->body), "(anonymous)");
        return true;
    }

    bool visit(AstExprBinary* node) override
    {
        if ((node->op == AstExprBinary::And || node->op == AstExprBinary::Or) && !ignores.covers(node->location))
        {
            emit(EviLuauSiteBranch, node->location, NoPosition, "binary-expr");
            emit(EviLuauSiteExprArm, node->left->location);
            emit(EviLuauSiteExprArm, node->right->location);
        }
        return true;
    }

    bool visit(AstExprIfElse* node) override
    {
        if (chained.count(node) || ignores.covers(node->location))
            return true;

        emit(EviLuauSiteBranch, node->location, NoPosition, "expr-if");
        emit(EviLuauSiteExprArm, node->trueExpr->location);
        while (AstExprIfElse* next = node->falseExpr->as<AstExprIfElse>())
        {
            chained.insert(next);
            emit(EviLuauSiteExprArm, next->trueExpr->location);
            node = next;
        }
        emit(EviLuauSiteExprArm, node->falseExpr->location);
        return true;
    }

    bool visit(AstStatIf* node) override
    {
        if (chained.count(node) || ignores.covers(node->location))
            return true;

        std::vector<AstStatBlock*> arms{node->thenbody};
        AstStatIf* last = node;
        while (last->elsebody && last->elsebody->is<AstStatIf>())
        {
            last = last->elsebody->as<AstStatIf>();
            chained.insert(last);
            arms.push_back(last->thenbody);
        }

        const Position implicitElse = arms.back()->location.end;
        const bool hasImplicitElse = !last->elsebody && !ignores.dropsImplicitElse(node);
        if (last->elsebody)
            if (AstStatBlock* block = last->elsebody->as<AstStatBlock>())
                arms.push_back(block);

        std::vector<AstStatBlock*> counted;
        for (AstStatBlock* arm : arms)
            if (!ignores.covers(arm->location))
                counted.push_back(arm);

        if (counted.empty() && !hasImplicitElse)
            return true;

        emit(EviLuauSiteBranch, node->location, NoPosition, "if");
        for (AstStatBlock* arm : counted)
            emit(EviLuauSiteBlockArm, arm->location, firstStatement(arm));
        if (hasImplicitElse)
            emit(EviLuauSiteImplicitElseArm, Location(node->location.begin, node->location.begin), implicitElse);
        return true;
    }

private:
    static bool isCounted(AstStat* stat)
    {
        return stat->is<AstStatAssign>() || stat->is<AstStatBlock>() || stat->is<AstStatBreak>() || stat->is<AstStatCompoundAssign>() ||
               stat->is<AstStatContinue>() || stat->is<AstStatExpr>() || stat->is<AstStatFor>() || stat->is<AstStatForIn>() ||
               stat->is<AstStatFunction>() || stat->is<AstStatIf>() || stat->is<AstStatLocal>() || stat->is<AstStatLocalFunction>() ||
               stat->is<AstStatRepeat>() || stat->is<AstStatReturn>() || stat->is<AstStatWhile>();
    }

    static Position firstStatement(AstStatBlock* block)
    {
        return block->body.size > 0 ? block->body.data[0]->location.begin : block->location.begin;
    }

    static std::string exprName(AstExpr* expr)
    {
        if (AstExprGlobal* global = expr->as<AstExprGlobal>())
            return global->name.value;
        if (AstExprLocal* local = expr->as<AstExprLocal>())
            return local->local->name.value;
        if (AstExprIndexName* index = expr->as<AstExprIndexName>())
            return exprName(index->expr) + index->op + index->index.value;
        return "(anonymous)";
    }

    void namedFunction(const Location& location, AstExprFunction* func, const std::string& name)
    {
        // An ignored declaration still falls through to its AstExprFunction,
        // which the same region covers.
        if (ignores.covers(location))
            return;
        namedFunctions.insert(func);
        emit(EviLuauSiteFunction, location, firstStatement(func->body), name);
    }

    void emit(EviLuauSiteKind kind, const Location& location, const Position& body = NoPosition, std::string_view name = {})
    {
        EviLuauSite site{
            kind,
            {location.begin.line, location.begin.column},
            {location.end.line, location.end.column},
            {body.line, body.column},
            name.data(),
            name.size(),
        };
        callback(context, &site);
    }

    const Ignores& ignores;
    void* context;
    EviLuauSiteCallback callback;
    std::unordered_set<AstExprFunction*> namedFunctions;
    std::unordered_set<AstNode*> chained;
};

} // namespace

// Reports every site of `source` to `callback`, or only its syntax errors.
extern "C" void evi_luau_coverage_sites(const char* source, std::size_t length, void* context, EviLuauSiteCallback callback)
{
    Allocator allocator;
    AstNameTable names(allocator);
    ParseOptions options;
    options.captureComments = true;

    ParseResult result = Parser::parse(source, length, names, allocator, options);
    if (!result.errors.empty())
    {
        for (const ParseError& error : result.errors)
        {
            const Location& location = error.getLocation();
            EviLuauSite site{
                EviLuauSiteError,
                {location.begin.line, location.begin.column},
                {location.end.line, location.end.column},
                {0, 0},
                error.getMessage().data(),
                error.getMessage().size(),
            };
            callback(context, &site);
        }
        return;
    }

    Ignores ignores(result.root, result.commentLocations, std::string_view(source, length));
    SiteCollector collector(ignores, context, callback);
    result.root->visit(&collector);
}
