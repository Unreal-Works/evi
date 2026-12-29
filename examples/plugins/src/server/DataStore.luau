--!strict
-- DataStoreService, or files on this computer while evi dev runs.
local DataStoreService = game:GetService("DataStoreService")
local HttpService = game:GetService("HttpService")

local evi = require("@evi")

export type DataStore = {
	GetAsync: (self: DataStore, key: string) -> any,
	SetAsync: (self: DataStore, key: string, value: any) -> (),
	RemoveAsync: (self: DataStore, key: string) -> (),
	UpdateAsync: (self: DataStore, key: string, change: (old: any) -> any) -> any,
}

local function localStore(url: string): DataStore
	local function request(method: "GET" | "PUT" | "DELETE", key: string, body: string?): string?
		local response = HttpService:RequestAsync({
			Url = `{url}/{HttpService:UrlEncode(key)}`,
			Method = method,
			Body = body,
		})
		if response.StatusCode == 404 then
			return nil
		end
		assert(response.Success, response.Body)
		return response.Body
	end

	local store = {} :: DataStore

	function store:GetAsync(key)
		local body = request("GET", key)
		return if body then HttpService:JSONDecode(body) else nil
	end

	function store:SetAsync(key, value)
		request("PUT", key, HttpService:JSONEncode(value))
	end

	function store:RemoveAsync(key)
		request("DELETE", key)
	end

	function store:UpdateAsync(key, change)
		local value = change(self:GetAsync(key))
		if value ~= nil then
			self:SetAsync(key, value)
		end
		return value
	end

	return store
end

local DataStore = {}

function DataStore.get(name: string): DataStore
	if evi.url then
		return localStore(`{evi.url}/datastore/{HttpService:UrlEncode(name)}`)
	end
	return DataStoreService:GetDataStore(name) :: any
end

return DataStore
