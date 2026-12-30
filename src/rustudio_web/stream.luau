-- What evi's plugin uses in Rustudio web instead of HttpService:CreateWebStreamClient,
-- which doesn't work there. The page has the WebSocket, and answers these requests
-- itself. See page.js.
local HttpService = game:GetService("HttpService")

local function signal()
	local handlers = {}
	return {
		Connect = function(_, handler)
			local connection = {}
			handlers[connection] = handler
			function connection.Disconnect()
				handlers[connection] = nil
			end
			return connection
		end,
		fire = function(...)
			for _, handler in table.clone(handlers) do
				task.spawn(handler, ...)
			end
		end,
	}
end

return function(options)
	local origin, path = string.match(options.Url, "^ws(s?://[^/]+)(.*)$")
	local url = `http{origin}/rustudio/stream/{HttpService:GenerateGUID(false)}{path}`
	local open = true
	local client = { MessageReceived = signal(), Closed = signal(), Error = signal() }

	function client.Close()
		if open then
			open = false
			task.spawn(pcall, HttpService.RequestAsync, HttpService, { Url = url, Method = "DELETE" })
			client.Closed.fire()
		end
	end

	-- Deferred, for the plugin to connect its handlers first.
	task.defer(function()
		while open do
			local ok, response = pcall(HttpService.RequestAsync, HttpService, { Url = url, Method = "GET" })
			if not open then
				return
			elseif ok and response.StatusCode == 200 then
				client.MessageReceived.fire(response.Body)
			elseif ok and response.StatusCode == 410 then
				open = false
				client.Closed.fire()
			elseif not ok or response.StatusCode ~= 204 then
				open = false
				client.Error.fire(0, tostring(if ok then response.StatusCode else response))
			end
		end
	end)
	return client
end
