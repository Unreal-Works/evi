-- Runs Jest in the place that `evi test` built and hands the results back as
-- JSON through StudioTestService:EndTest.
--
-- The stand-ins for CoreScriptSyncService and FileSystemService follow
-- jest-roblox-cli (luau/mock), Copyright (c) 2026 Christopher Buss, MIT
-- License. See src/testing/coverage/LICENSE-jest-roblox-cli.

local HttpService = game:GetService("HttpService")
local StudioTestService = game:GetService("StudioTestService")

local support = game:GetService("ServerStorage"):WaitForChild("EviTest")
local options = HttpService:JSONDecode(support.Options.Value)

local pathOf: { [Instance]: string } = {}
local fileExists: { [string]: boolean } = {}
for _, file in support.Files:GetChildren() do
	if file.Value then
		pathOf[file.Value] = file.Name
		fileExists[file.Name] = true
	end
end

local function filePathOf(instance: Instance): string
	return pathOf[instance] or (string.gsub(instance:GetFullName(), "%.", "/"))
end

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
_G.__EVI_TEST_SERVICES = {
	CoreScriptSyncService = CoreScriptSyncService,
	FileSystemService = FileSystemService,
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
			error = if file.testExecError
				then file.failureMessage or describe(file.testExecError)
				else nil,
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
		coverage = _G.__EVI_COVERAGE,
	}
end

-- JSONEncode rejects strings that aren't valid UTF-8, which a test title or a
-- received value may well be.
local function toValidUtf8(value: any): any
	if type(value) == "string" then
		local _, invalid = utf8.len(value)
		while invalid do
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

local ok, result = pcall(run)
local report = if ok then { results = result } else { error = describe(result) }
local encoded, json = pcall(HttpService.JSONEncode, HttpService, report)
if not encoded then
	json = HttpService:JSONEncode(toValidUtf8(report))
end
StudioTestService:EndTest(json)
