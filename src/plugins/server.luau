-- Runs the server side of one plugin.
local host = require("@evi/host")
local task = require("@lune/task")

local function trace(err)
	return debug.traceback(tostring(err), 2)
end

local ok, err = xpcall(function()
	local main = host.load()()
	if type(main) ~= "function" then
		error("server.luau has to return a function", 0)
	end
	main(host.server)
end, trace)
if not ok then
	return host.fail(err)
end
host.ready()

while true do
	local handler, request, reply = host.next()
	task.spawn(function()
		reply(xpcall(handler, trace, request))
	end)
end
