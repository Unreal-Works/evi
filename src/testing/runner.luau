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

type Split = {
	-- Who runs each block, which is one of the file's tests or `describe` blocks.
	owners: { [string]: number },
	-- Takes the blocks that evi doesn't know yet, such as new ones.
	first: number,
	-- How many workers have a part.
	count: number,
}
-- The test files that several workers run a part of.
local splits: { [string]: Split } = {}
-- How many test files there are, for all workers together.
local fileCount: number?

-- Every worker finds all test files, and then keeps its own share of them. The
-- shares fit together, because all workers split the same list the same way: what
-- takes longest first, each to whoever gets done with it first.
_G.__EVI_TEST_SHARE = function(tests: { { path: string, script: ModuleScript } })
	fileCount = #tests
	if not worker then
		return tests
	end
	local count = {}
	for _, test in tests do
		count[test.path] = (count[test.path] or 0) + 1
	end

	type Work = { test: number, path: string, block: string, cost: number, setup: number }
	local list: { Work } = {}
	for index, test in tests do
		local known = options.split[test.path]
		-- Several projects can have the same file, and each runs all of it.
		if known and count[test.path] == 1 and next(known.blocks) then
			for block, time in known.blocks do
				table.insert(
					list,
					{ test = index, path = test.path, block = block, cost = math.max(1, time), setup = known.setup }
				)
			end
		else
			local time = options.times[test.path] or #test.script.Source * options.timePerByte
			table.insert(list, { test = index, path = test.path, block = "", cost = math.max(1, time), setup = 0 })
		end
	end
	table.sort(list, function(a, b)
		if a.cost ~= b.cost then
			return a.cost > b.cost
		elseif a.path ~= b.path then
			return a.path < b.path
		elseif a.block ~= b.block then
			return a.block < b.block
		end
		return a.test < b.test
	end)

	local loads = table.create(worker.count, 0)
	local owners: { [number]: { [number]: boolean } } = {}
	local blocks: { [string]: { [string]: number } } = {}
	for _, work in list do
		local with = owners[work.test] or {}
		owners[work.test] = with
		local best, bestLoad = 1, math.huge
		for index, load in loads do
			-- Everyone with a part of the file runs what comes before its tests.
			local after = load + work.cost + (if with[index] then 0 else work.setup)
			if after < bestLoad then
				best, bestLoad = index, after
			end
		end
		loads[best] = bestLoad
		with[best] = true
		if work.block ~= "" then
			blocks[work.path] = blocks[work.path] or {}
			blocks[work.path][work.block] = best
		end
	end

	local share = {}
	for index, test in tests do
		local with = owners[index]
		if with[worker.index] then
			table.insert(share, test)
		end
		local first, count = math.huge, 0
		for other in with do
			first = math.min(first, other)
			count += 1
		end
		if count > 1 then
			splits[test.path] = { owners = blocks[test.path], first = first, count = count }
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
-- Roblox also limits how often deferred threads can defer another one in a row. On a
-- simulated clock, no time goes by before the break, so there it's the only limit.
local MAX_DEFERRED = if options.simulated then 4 else 65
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

-- On a simulated clock, a script can't tell how long something really takes. So evi
-- looks at when these lines come out of Rustudio, before and after each file.
local marks = 0
local marksOf: { [string]: { number } } = {}

local function mark(): number?
	if not options.simulated then
		return nil
	end
	marks += 1
	warn("evi:mark " .. marks)
	-- They come out at the end of a step.
	task.wait()
	return marks
end

-- What this worker ran of a file in `options.split`.
type Part = {
	-- For each test that it ran, which one of the file that is and its block.
	tests: { { index: number, block: string } },
	-- Whether none of the tests were for this worker.
	empty: boolean,
	snapshots: { path: string, changed: { string }, unchecked: { string } }?,
}
local parts: { [string]: Part } = {}

local function countTests(block: any): number
	if block.type == "test" then
		return 1
	end
	local count = 0
	for _, child in block.children do
		count += countTests(child)
	end
	return count
end

-- Called when Jest has loaded a file and is about to run its tests. Takes out those
-- that are for other workers.
-- selene: allow(global_usage)
_G.__EVI_TEST_SELECT = function(root: any)
	local file = running.file
	if not file or not options.split[file] then
		return
	end
	-- Files often have a single block around all of their tests.
	local parent = root
	while #parent.children == 1 and parent.children[1].type == "describeBlock" do
		parent = parent.children[1]
	end
	local split = splits[file]
	local part: Part = { tests = {}, empty = false }
	local mine = {}
	local index = 0
	for _, child in parent.children do
		local block = tostring(child.name)
		local isMine = not split or (split.owners[block] or split.first) == (worker :: any).index
		if isMine then
			table.insert(mine, child)
		end
		for _ = 1, countTests(child) do
			index += 1
			if isMine then
				table.insert(part.tests, { index = index, block = block })
			end
		end
	end
	part.empty = index > 0 and #part.tests == 0
	parent.children = mine
	parts[file] = part
end

-- Every worker has the whole snapshot file, but only runs some of the tests for it.
-- evi puts together what they changed and which snapshots none of them used.
local snapshotsBefore: { [any]: { [string]: string } } = {}

-- selene: allow(global_usage)
_G.__EVI_TEST_SNAPSHOTS = {
	loaded = function(state: any)
		if running.file and splits[running.file] then
			snapshotsBefore[state] = table.clone(state._snapshotData)
		end
	end,
	-- Called right before Jest cleans up and writes the file.
	done = function(state: any, tests: { { fullName: string, status: string } })
		local before = snapshotsBefore[state]
		local part = parts[running.file :: string]
		if not before or not part then
			return
		end
		snapshotsBefore[state] = nil
		for _, test in tests do
			if test.status == "pending" or test.status == "failed" then
				state:markSnapshotsAsCheckedForTest(test.fullName)
			end
		end
		local changed = {}
		for key, text in state._snapshotData do
			if before[key] ~= text then
				table.insert(changed, key)
			end
		end
		part.snapshots = {
			path = snapshotPath(state._snapshotPath.getPath()),
			changed = changed,
			unchecked = state:getUncheckedKeys(),
		}
		state._uncheckedKeys:clear()
		state._dirty = next(state._snapshotData) ~= nil
	end,
}

-- Wrapped around the functions with which Jest runs a file, and a test or hook.
-- selene: allow(global_usage)
_G.__EVI_TEST_WRAPPERS = {
	runTest = function(runTest)
		return function(file: ModuleScript, ...)
			local args = table.pack(...)
			local path = filePathOf(file)
			local first = mark()
			local promise = runApart(function()
				running = { file = path }
				return runTest(file, table.unpack(args, 1, args.n))
			end)
			if first then
				marksOf[path] = { first, mark() :: number }
			end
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

-- What evi gets to know about a test file. Nil if none of its tests were for this worker.
local function resultsOf(file: any): any
	local part = parts[file.testFilePath]
	-- Jest finds it wrong that there are no tests.
	if part and part.empty then
		return nil
	end
	local tests = {}
	for index, test in file.testResults or {} do
		local place = if part then part.tests[index] else nil
		table.insert(tests, {
			index = if place then place.index else nil,
			block = if place then place.block else nil,
			ancestors = test.ancestorTitles,
			title = test.title,
			status = test.status,
			duration = test.duration,
			failures = test.failureMessages,
		})
	end
	return {
		path = file.testFilePath,
		project = if file.displayName then file.displayName.name else nil,
		-- Set when the file itself failed to load or run.
		error = if file.testExecError then file.failureMessage or describe(file.testExecError) else nil,
		duration = if file.perfStats then file.perfStats.runtime else nil,
		tests = tests,
		marks = marksOf[file.testFilePath],
		snapshots = if part then part.snapshots else nil,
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

local function encode(value: any): string
	local ok, json = pcall(HttpService.JSONEncode, HttpService, value)
	return if ok then json else HttpService:JSONEncode(toValidUtf8(value))
end

-- Rustudio keeps a limited number of lines, and the game's own output needs them too.
local LIVE_INTERVAL = 0.2

-- What happened since evi last heard from this worker.
local live = {
	files = {} :: { any },
	tests = {} :: { any },
	-- Set while there is something to tell.
	changed = false,
	-- The last known `running`, and its test.
	file = running,
	test = nil :: any,
	-- `running` for a file that is over.
	over = nil :: any,
	-- The number of tests in the running file, once it has loaded.
	count = nil :: number?,
	last = 0,
}
-- Tells the tests of the running file apart. One that is retried has several results.
local numbers: { [any]: number } = {}
local numbered = 0

-- Lets evi show results before the run is over. Rustudio passes on warnings at the end
-- of each step.
local function report()
	local isRunning = running ~= live.over
	warn("evi:live " .. encode({
		total = fileCount,
		done = live.files,
		file = if isRunning then running.file else nil,
		count = if isRunning then live.count else nil,
		tests = live.tests,
		test = if isRunning then running.test else nil,
	}))
	live.files, live.tests = {}, {}
	live.file, live.test = running, running.test
	live.changed = false
	live.last = os.clock()
end

RunService.Heartbeat:Connect(function()
	local changed = live.changed or live.file ~= running or live.test ~= running.test
	if #live.files > 0 or changed and os.clock() - live.last >= LIVE_INTERVAL then
		report()
	end
end)

-- selene: allow(global_usage)
_G.__EVI_TEST_LIVE = {
	-- Called when Jest has loaded a file and is about to run its tests.
	loaded = function(root: any)
		live.count = countTests(root)
		live.changed = true
	end,
	-- Called for everything that happens in a file.
	event = function(_self: any, event: any)
		local name, test = event.name, event.test
		if name ~= "test_done" and name ~= "test_skip" and name ~= "test_todo" then
			return
		end
		if not numbers[test] then
			numbered += 1
			numbers[test] = numbered
		end
		local titles = titlesOf(test)
		local title = table.remove(titles)
		table.insert(live.tests, {
			index = numbers[test],
			ancestors = titles,
			title = title,
			status = if name == "test_skip"
				then "skipped"
				elseif name == "test_todo" then "todo"
				elseif #test.errors > 0 then "failed"
				else "passed",
			duration = test.duration,
		})
		live.changed = true
	end,
	-- Called with what tells Jest's reporters about each file.
	watch = function(dispatcher: any)
		local onTestFileResult = dispatcher.default.onTestFileResult
		dispatcher.default.onTestFileResult = function(self, test, result, ...)
			local split = splits[result.testFilePath]
			table.insert(live.files, {
				path = result.testFilePath,
				parts = if split then split.count else 1,
				results = resultsOf(result),
			})
			live.over = running
			live.tests, live.count = {}, nil
			table.clear(numbers)
			numbered = 0
			return onTestFileResult(self, test, result, ...)
		end
		return dispatcher
	end,
}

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
	for _, result in results.testResults do
		table.insert(files, resultsOf(result))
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

local timeout = task.delay(options.timeout, function()
	report()
	StudioTestService:EndTest(encode({ timedOut = running }))
end)

local ok, result = pcall(run)
local json = encode(if ok then { results = result } else { error = describe(result) })
task.cancel(timeout)
report()
StudioTestService:EndTest(json)
-- Rustudio doesn't stop right away, and when a script ends the run twice, the last
-- value can win. evi does so for a script that returns, so this one never does.
coroutine.yield()
