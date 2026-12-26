-- Part of Jest's runtime in the places that `evi test` builds. See sandbox.rs.

-- The locals of the modules that were loaded with some.
local localsOf: { [any]: { string } } = setmetatable({}, { __mode = "k" }) :: any

-- All that modules have in common.
local globals = getfenv(1)

local sandbox = {}

-- Stands in for `debug.loadmodule`, with the module's locals in front of its code.
function sandbox.load(loadmodule: any, module: ModuleScript): ...any
	local source = module.Source
	-- selene: allow(global_usage)
	local entry = _G.__EVI_TEST_LOCALS[module]
	-- evi only knows the source that it built the place with.
	if entry and entry.length == #source then
		local start = 1
		for _ = 1, entry.line do
			start = string.find(source, "\n", start, true) + 1
		end
		local locals = if #entry.names > 0 then `local {table.concat(entry.names, ", ")} = ... ` else ""
		-- Luau keeps the first copy of a function that uses the module's locals for as
		-- long as the module is loaded, and with it all that a finished test file had.
		-- It doesn't for locals in a loop.
		module.Source = string.sub(source, 1, start - 1)
			.. "repeat "
			.. locals
			.. string.sub(source, start)
			.. "\nuntil true"
		local loaded, _, cleanup = loadmodule(module)
		module.Source = source
		-- It fails for a module that already has as many locals as Luau allows.
		if loaded then
			localsOf[loaded] = entry.names
			return loaded, nil, cleanup
		end
	end
	return loadmodule(module)
end

-- Stands in for `getfenv`, which slows down what uses the environment.
function sandbox.getfenv(loaded: any, module: ModuleScript): any
	if localsOf[loaded] then
		return setmetatable({ script = module }, { __index = globals })
	end
	return getfenv(loaded)
end

-- Gives a module what Jest wants it to see: the values for its locals, or else
-- the whole environment.
function sandbox.enter(loaded: any, environment: any): ...any
	local names = localsOf[loaded]
	if not names then
		setfenv(loaded, environment)
		return
	end
	local values = {}
	for index, name in names do
		values[index] = environment[name]
	end
	return table.unpack(values, 1, #names)
end

return sandbox
