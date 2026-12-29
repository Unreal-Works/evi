--!strict
-- Keeps each key of each store in a JSON file, such as data/Coins/player_1.json.
local fs = require("@lune/fs")
local net = require("@lune/net")

-- Names can have slashes and dots in them, which must not lead anywhere else.
local function encode(name: string): string
	return (net.urlEncode(name):gsub("%.", "%%2E"))
end

return function(server: EviServer)
	local root = server.options.folder

	local function find(request: EviRequest): (string, string)
		local folder = `{root}/{encode(request.params.store)}`
		return `{folder}/{encode(request.params.key)}.json`, folder
	end

	server.get("/datastore/:store/:key", function(request)
		local file = find(request)
		if not fs.isFile(file) then
			return { status = 404 }
		end
		return { headers = { ["content-type"] = "application/json" }, body = fs.readFile(file) }
	end)

	server.put("/datastore/:store/:key", function(request)
		local file, folder = find(request)
		fs.writeDir(folder)
		fs.writeFile(file, request.body)
		return nil
	end)

	server.delete("/datastore/:store/:key", function(request)
		local file = find(request)
		if fs.isFile(file) then
			fs.removeFile(file)
		end
		return nil
	end)

	server.delete("/datastore", function()
		if fs.isDir(root) then
			fs.removeDir(root)
		end
		return nil
	end)
end
