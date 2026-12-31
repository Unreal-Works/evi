// `luau-lsp analyze` checks one file after the other. This has it check them on all
// cores before that, so that its own loop only has to report the results.

#include "LSP/Workspace.hpp"
#include "Platform/RobloxPlatform.hpp"

#include <condition_variable>
#include <deque>
#include <functional>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

// The call in AnalyzeCli.cpp has a list that isn't const, so it prefers this one over
// luau-lsp's own, which it defines itself.
std::vector<std::string> getFilesToAnalyze(std::vector<std::string>& paths, WorkspaceFolder* workspace);

#include "../vendor/luau-lsp/src/AnalyzeCli.cpp"

namespace
{

// What the threads in `evi_luau_analyze_work` do.
struct Work
{
    std::mutex mutex;
    std::condition_variable wake;
    std::condition_variable idle;
    std::deque<std::function<void()>> tasks;
    std::size_t busy = 0;
    std::size_t done = 0;
    bool active = false;
};

// Never destroyed, because luau-lsp can exit while threads still wait for tasks.
Work& g_work = *new Work;

// Makes types in an arena that all modules share, so only one at a time can.
struct OneAtATime final : Luau::MagicFunction
{
    std::shared_ptr<Luau::MagicFunction> inner;
    std::shared_ptr<std::mutex> mutex;

    OneAtATime(std::shared_ptr<Luau::MagicFunction> inner, std::shared_ptr<std::mutex> mutex)
        : inner(std::move(inner))
        , mutex(std::move(mutex))
    {
    }

    std::optional<Luau::WithPredicate<Luau::TypePackId>> handleOldSolver(Luau::TypeChecker& typeChecker, const Luau::ScopePtr& scope,
        const Luau::AstExprCall& expr, Luau::WithPredicate<Luau::TypePackId> withPredicate) override
    {
        std::lock_guard lock(*mutex);
        return inner->handleOldSolver(typeChecker, scope, expr, std::move(withPredicate));
    }

    bool infer(const Luau::MagicFunctionCallContext& context) override
    {
        std::lock_guard lock(*mutex);
        return inner->infer(context);
    }
};

void guardLookups(Luau::TypeId ty, const std::shared_ptr<std::mutex>& mutex)
{
    auto* instance = Luau::getMutable<Luau::ExternType>(Luau::follow(ty));
    if (!instance)
        return;
    for (const char* name : {"FindFirstAncestor", "FindFirstChild", "WaitForChild"})
    {
        auto prop = instance->props.find(name);
        if (prop == instance->props.end() || !prop->second.readTy)
            continue;
        // The old solver has two overloads of WaitForChild.
        std::vector<Luau::TypeId> functions{Luau::follow(*prop->second.readTy)};
        if (auto* overloads = Luau::get<Luau::IntersectionType>(functions[0]))
            functions = overloads->parts;
        for (Luau::TypeId ty : functions)
        {
            auto* function = Luau::getMutable<Luau::FunctionType>(Luau::follow(ty));
            if (function && function->magic && !std::dynamic_pointer_cast<OneAtATime>(function->magic))
                function->magic = std::make_shared<OneAtATime>(function->magic, mutex);
        }
    }
}

// The types of instances are made when something first needs them, which isn't safe
// from several threads. So make them all now.
void makeInstanceTypes(WorkspaceFolder& workspace)
{
    auto* platform = dynamic_cast<RobloxPlatform*>(workspace.platform.get());
    if (!platform || !platform->rootSourceNode)
        return;

    auto mutex = std::make_shared<std::mutex>();
    const Luau::GlobalTypes& globals = workspace.frontend.globals;
    std::vector<const SourceNode*> nodes{platform->rootSourceNode};
    while (!nodes.empty())
    {
        const SourceNode* node = nodes.back();
        nodes.pop_back();
        // Making the type of an instance also makes placeholders for its children.
        if (auto type = node->tys.find(&globals); type != node->tys.end())
            guardLookups(type->second, mutex);
        nodes.insert(nodes.end(), node->children.begin(), node->children.end());
    }
    // Services and others that got their children from the sourcemap.
    for (const auto& [_, type] : globals.globalScope->exportedTypeBindings)
        guardLookups(type.type, mutex);
}

void checkInParallel(WorkspaceFolder& workspace, const std::vector<std::string>& files)
{
    makeInstanceTypes(workspace);

    for (const std::string& file : files)
        workspace.frontend.queueModuleCheck(workspace.fileResolver.getModuleName(Uri::file(file)));

    // The same as in WorkspaceFolder::checkSimple.
    Luau::FrontendOptions options{/* retainFullTypeGraphs: */ false, /* forAutocomplete: */ false, /* runLintChecks: */ true};
    try
    {
        workspace.frontend.checkQueuedModules(options,
            [](std::vector<std::function<void()>> tasks)
            {
                {
                    std::lock_guard lock(g_work.mutex);
                    for (auto& task : tasks)
                        g_work.tasks.push_back(std::move(task));
                }
                g_work.wake.notify_all();
            });
    }
    catch (const Luau::InternalCompilerError&)
    {
        // luau-lsp gets to the modules that are left one by one, and warns about this one.
    }

    // A thread still holds on to its last module for a moment after it's checked.
    std::unique_lock lock(g_work.mutex);
    g_work.idle.wait(lock, [] { return g_work.busy == 0 && g_work.tasks.empty(); });
}

} // namespace

std::vector<std::string> getFilesToAnalyze(std::vector<std::string>& paths, WorkspaceFolder* workspace)
{
    std::vector<std::string> files = getFilesToAnalyze(std::as_const(paths), workspace);

    bool parallel;
    {
        std::lock_guard lock(g_work.mutex);
        parallel = g_work.active;
    }
    if (parallel && workspace)
        checkInParallel(*workspace, files);
    return files;
}

extern "C" void evi_luau_analyze_start()
{
    std::lock_guard lock(g_work.mutex);
    g_work.active = true;
    g_work.done = 0;
}

// Checks modules on this thread until `evi_luau_analyze_stop`. The threads come from Rust,
// because C++ can't choose the size of their stacks.
extern "C" void evi_luau_analyze_work()
{
    std::unique_lock lock(g_work.mutex);
    for (;;)
    {
        g_work.wake.wait(lock, [] { return !g_work.active || !g_work.tasks.empty(); });
        if (g_work.tasks.empty())
            break;
        auto task = std::move(g_work.tasks.front());
        g_work.tasks.pop_front();
        ++g_work.busy;
        lock.unlock();
        task();
        task = nullptr;
        lock.lock();
        --g_work.busy;
        ++g_work.done;
        g_work.idle.notify_all();
    }
}

// Returns how many modules the threads have checked.
extern "C" std::size_t evi_luau_analyze_stop()
{
    std::size_t done;
    {
        std::lock_guard lock(g_work.mutex);
        g_work.active = false;
        done = g_work.done;
    }
    g_work.wake.notify_all();
    return done;
}
