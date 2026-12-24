--!nonstrict
-- Runs Jest in the place that `evi test` built and hands the results back as
-- JSON through StudioTestService:EndTest.
--
-- The stand-ins for CoreScriptSyncService and FileSystemService follow
-- jest-roblox-cli (luau/mock), Copyright (c) 2026 Christopher Buss, MIT
-- License. See src/testing/coverage/LICENSE-jest-roblox-cli.

local HttpService = game:GetService("HttpService")
local RunService = game:GetService("RunService")
local StudioTestService = game:GetService("StudioTestService")

local support = game:GetService("ServerStorage"):WaitForChild("EviTest")
local options = HttpService:JSONDecode(support.Options.Value)

local pathOf: { [Instance]: string } = {}
local fileExists: { [string]: boolean } = {}
local searchModules: { { path: string, script: ModuleScript } } = {}

local function filePathOf(instance: Instance): string
	return pathOf[instance] or (string.gsub(instance:GetFullName(), "%.", "/"))
end

local function isSkippedDefaultPath(path: string): boolean
	return string.find(path, "_Index/", 1, true) ~= nil
		or string.find(path, "node_modules/", 1, true) ~= nil
		or string.find(path, "__snapshots__/", 1, true) ~= nil
end

for _, file in support.Files:GetChildren() do
	if file.Value then
		pathOf[file.Value] = file.Name
		fileExists[file.Name] = true
		if file.Value:IsA("ModuleScript") and (not options.skipDependencies or not isSkippedDefaultPath(file.Name)) then
			table.insert(searchModules, {
				path = file.Name,
				script = file.Value,
			})
		end
	end
end

local extraModules = support:FindFirstChild("ExtraModules")
if extraModules then
	for _, entry in extraModules:GetChildren() do
		if entry:IsA("ObjectValue") and entry.Value and entry.Value:IsA("ModuleScript") then
			table.insert(searchModules, {
				path = filePathOf(entry.Value),
				script = entry.Value,
			})
		end
	end
end

_G.__EVI_TEST_SEARCH_FILES = function(context: any)
	local rootDir = context.config.rootDir
	local allUnderGame = rootDir == game
	local out = {}
	for _, entry in searchModules do
		if allUnderGame or entry.script:IsDescendantOf(rootDir) then
			table.insert(out, entry)
		end
	end
	return out
end

-- Which of several workers this is, if there are more.
local worker: { index: number, count: number }? = _G.__EVI_TEST_WORKER

-- Every worker finds all test files, and then keeps its own share of them. The
-- shares fit together, because all workers split the same list the same way:
-- the longest file first, each to whoever has the least to do.
_G.__EVI_TEST_SHARE = function(tests: { { path: string, script: ModuleScript } })
	if not worker then
		return tests
	end
	local costs, order = {}, {}
	for index, test in tests do
		costs[index] = math.max(1, options.times[test.path] or #test.script.Source * options.timePerByte)
		order[index] = index
	end
	table.sort(order, function(a, b)
		if costs[a] ~= costs[b] then
			return costs[a] > costs[b]
		elseif tests[a].path ~= tests[b].path then
			return tests[a].path < tests[b].path
		end
		return a < b
	end)
	local loads = table.create(worker.count, 0)
	local mine = {}
	for _, index in order do
		local lightest = 1
		for other, load in loads do
			if load < loads[lightest] then
				lightest = other
			end
		end
		loads[lightest] += costs[index]
		mine[index] = lightest == worker.index
	end
	local share = {}
	for index, test in tests do
		if mine[index] then
			table.insert(share, test)
		end
	end
	return share
end

-- Read by Jest's runtime, see sandbox.luau.
local locals: { [ModuleScript]: { length: number, line: number, names: { string } } } = {}
for _, entry in support.Locals:GetChildren() do
	local parts = string.split(entry.Name, " ")
	if entry.Value then
		locals[entry.Value] = {
			length = tonumber(parts[1]) :: number,
			line = tonumber(parts[2]) :: number,
			names = table.move(parts, 3, #parts, 1, {}),
		}
	end
end
-- selene: allow(global_usage)
_G.__EVI_TEST_LOCALS = locals

-- Jest joins the path's directories with backslashes and names snapshot files
-- `.snap.lua`. Keep a file that already has that name and use `.snap.luau` for
-- new ones.
local function snapshotPath(path: string): string
	path = string.gsub(path, "\\", "/")
	return if fileExists[path] then path else (string.gsub(path, "%.snap%.lua$", ".snap.luau"))
end

local written: { [string]: string } = {}
local removed: { [string]: boolean } = {}

local FileSystemService = {}

function FileSystemService:WriteFile(path: string, contents: string)
	path = snapshotPath(path)
	written[path] = contents
	removed[path] = nil
end

function FileSystemService:CreateDirectories(_path: string) end

function FileSystemService:IsRegularFile(path: string): boolean
	path = snapshotPath(path)
	return written[path] ~= nil or (fileExists[path] == true and not removed[path])
end

function FileSystemService:Exists(path: string): boolean
	return self:IsRegularFile(path)
end

function FileSystemService:Remove(path: string)
	path = snapshotPath(path)
	written[path] = nil
	if fileExists[path] then
		removed[path] = true
	end
end

local CoreScriptSyncService = {}

function CoreScriptSyncService:GetScriptFilePath(instance: Instance): string
	return filePathOf(instance)
end

-- Read by the service lookup that evi hooks in Jest's packages.
-- selene: allow(global_usage)
_G.__EVI_TEST_SERVICES = {
	CoreScriptSyncService = CoreScriptSyncService,
	FileSystemService = FileSystemService,
}

-- Roblox stops a script that goes too long without a yield, by default 10 seconds.
game:GetService("ScriptContext"):SetTimeout(options.scriptTimeout)

-- Jest only yields between files, so without a break now and then, that would be the limit for all
-- tests of a file together.
local BREAK_INTERVAL = math.min(options.scriptTimeout * 0.25, 1.0)
-- Roblox also limits how often deferred threads can defer another one in a row.
local MAX_DEFERRED = 65
local lastBreak = os.clock()
local deferred = 0

local function takeBreak()
	if os.clock() - lastBreak > BREAK_INTERVAL or deferred >= MAX_DEFERRED then
		task.wait()
		lastBreak = os.clock()
		deferred = 0
	end
end

type Job = {
	-- Waits for the job.
	waiting: thread,
	-- Does the job.
	worker: thread?,
	-- Runs the test or hook, if the job is one.
	body: thread?,
	bodyEnded: boolean?,
	settled: boolean?,
	-- Roblox stopped the script.
	stopped: boolean?,
	over: boolean?,
}

-- The file, and within it the test or hook, that Jest is running.
local jobs: { Job } = {}

local function isDead(thread: thread?): boolean
	return thread ~= nil and coroutine.status(thread) == "dead"
end

local function bodyWasStopped(job: Job): boolean
	return isDead(job.body) and not job.bodyEnded
end

-- Running over the time limit stops every thread that waits for the script to
-- return. If that included Jest, nothing would be left to end the run. So `start`
-- gets a thread of its own here, and Jest waits for it by yielding.
-- Returns the settled promise from `start`, or nil if the script was stopped.
local function runApart(start: (job: Job) -> any): any
	takeBreak()
	local job: Job = { waiting = coroutine.running() }
	local promise, problem
	deferred += 1
	job.worker = task.defer(function()
		local ok, result = pcall(start, job)
		if ok then
			result:awaitStatus()
			job.stopped = bodyWasStopped(job)
			job.settled = true
			-- The rest of Jest gets its time back when a test has used it up.
			takeBreak()
			promise = result
		else
			problem = result
		end
		if not job.over then
			task.spawn(job.waiting)
		end
	end)
	table.insert(jobs, job)
	coroutine.yield()
	table.remove(jobs)
	job.over = true
	if job.stopped then
		return nil
	elseif problem ~= nil then
		error(problem, 0)
	end
	return promise
end

RunService.Heartbeat:Connect(function()
	local job = jobs[#jobs]
	if job and (isDead(job.worker) or not job.settled and bodyWasStopped(job)) then
		job.stopped = true
		task.spawn(job.waiting)
	end
end)

local SCRIPT_TIMEOUT = string.format(
	"Script timeout: exhausted allowed execution time. This ran for %g seconds without a yield, "
		.. "such as task.wait(). Raise test.script_timeout or pass --script-timeout",
	options.scriptTimeout
)

-- What Jest is busy with, in case the run doesn't finish.
local running: { file: string?, test: { string }? } = {}

-- The titles of a test, or those around a hook and which one it is.
local function titlesOf(testOrHook: any): { string }
	local titles = { testOrHook.name or testOrHook.type }
	local block = testOrHook.parent
	while block and block.parent do
		table.insert(titles, 1, block.name)
		block = block.parent
	end
	return titles
end

-- Wrapped around the functions with which Jest runs a file, and a test or hook.
-- selene: allow(global_usage)
_G.__EVI_TEST_WRAPPERS = {
	runTest = function(runTest)
		return function(file: ModuleScript, ...)
			local args = table.pack(...)
			local promise = runApart(function()
				running = { file = filePathOf(file) }
				return runTest(file, table.unpack(args, 1, args.n))
			end)
			return promise or error({ message = SCRIPT_TIMEOUT, stack = "" })
		end
	end,
	callAsyncCircusFn = function(callAsyncCircusFn)
		return function(testOrHook, ...)
			local args = table.pack(...)
			local promise = runApart(function(job)
				running.test = titlesOf(testOrHook)
				local fn = testOrHook.fn
				local function body(...)
					job.body = coroutine.running()
					-- A stopped script can't make another call, so this only goes
					-- on after `pack` when Roblox let the test end by itself.
					local results = table.pack(pcall(fn, ...))
					job.bodyEnded = true
					if not results[1] then
						error(results[2], 0)
					end
					return results[2]
				end
				-- Jest passes `done` to functions with more than one parameter.
				local takesDone = debug.info(fn, "a") > 1
				local watched = setmetatable({
					fn = if takesDone
						then function(context, done)
							return body(context, done)
						end
						else function(context)
							return body(context)
						end,
				}, { __index = testOrHook, __newindex = testOrHook })
				return callAsyncCircusFn(watched, table.unpack(args, 1, args.n))
			end)
			if not promise then
				-- Points to where the test or hook was defined.
				local err = testOrHook.asyncError
				err.message = SCRIPT_TIMEOUT
				err.stack = string.gsub(err.stack, "^[^\n]*", SCRIPT_TIMEOUT)
				error(err)
			end
			return promise
		end
	end,
}

-- Jest rejects with a chain of promise errors. The innermost one is the cause.
local function describe(err: any): string
	while type(err) == "table" and type(err.parent) == "table" do
		err = err.parent
	end
	if type(err) == "table" and err.error ~= nil then
		err = err.error
	end
	if type(err) == "table" and err.message ~= nil then
		err = err.message
	end
	return tostring(err)
end

local function keys(set: { [string]: boolean }): { string }
	local list = {}
	for key in set do
		table.insert(list, key)
	end
	return list
end

local function run()
	local projects = {}
	for _, project in support.Projects:GetChildren() do
		table.insert(projects, if project:IsA("ObjectValue") then project.Value else project)
	end

	local Jest = (require :: any)(support.Jest.Value)
	local results = Jest.runCLI(game, {
		ci = options.ci,
		-- evi says so itself when nothing ran, and it prints the results.
		passWithNoTests = true,
		reporters = {},
		testNamePattern = options.testNamePattern,
		testPathPattern = if options.testPathPattern then { options.testPathPattern } else nil,
		updateSnapshot = options.updateSnapshot or nil,
		verbose = false,
	}, projects)
		:expect().results

	local files = {}
	for _, file in results.testResults do
		local tests = {}
		for _, test in file.testResults or {} do
			table.insert(tests, {
				ancestors = test.ancestorTitles,
				title = test.title,
				status = test.status,
				duration = test.duration,
				failures = test.failureMessages,
			})
		end
		table.insert(files, {
			path = file.testFilePath,
			project = if file.displayName then file.displayName.name else nil,
			-- Set when the file itself failed to load or run.
			error = if file.testExecError then file.failureMessage or describe(file.testExecError) else nil,
			duration = if file.perfStats then file.perfStats.runtime else nil,
			tests = tests,
		})
	end

	local snapshot = results.snapshot or {}
	return {
		files = files,
		snapshots = {
			added = snapshot.added,
			updated = snapshot.updated,
			matched = snapshot.matched,
			unmatched = snapshot.unmatched,
			obsolete = snapshot.unchecked,
			removed = snapshot.filesRemoved,
		},
		written = written,
		removed = keys(removed),
		-- selene: allow(global_usage)
		coverage = _G.__EVI_COVERAGE,
	}
end

-- JSONEncode rejects strings that aren't valid UTF-8, which a test title or a
-- received value may well be.
local function toValidUtf8(value: any): any
	if type(value) == "string" then
		local _, invalid = utf8.len(value)
		while invalid do
			-- selene: allow(bad_string_escape)
			value = string.sub(value, 1, invalid - 1) .. "\u{FFFD}" .. string.sub(value, invalid + 1)
			_, invalid = utf8.len(value)
		end
		return value
	elseif type(value) == "table" then
		local copy = {}
		for key, child in value do
			copy[toValidUtf8(key)] = toValidUtf8(child)
		end
		return copy
	end
	return value
end

local timeout = task.delay(options.timeout, function()
	StudioTestService:EndTest(HttpService:JSONEncode(toValidUtf8({ timedOut = running })))
end)

local ok, result = pcall(run)
local report = if ok then { results = result } else { error = describe(result) }
local encoded, json = pcall(HttpService.JSONEncode, HttpService, report)
if not encoded then
	json = HttpService:JSONEncode(toValidUtf8(report))
end
task.cancel(timeout)
StudioTestService:EndTest(json)
-- Rustudio doesn't stop right away, and when a script ends the run twice, the last
-- value can win. evi does so for a script that returns, so this one never does.
coroutine.yield()
