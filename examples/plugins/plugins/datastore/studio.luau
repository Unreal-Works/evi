--!strict
-- A button in Studio that deletes everything that was saved.
local HttpService = game:GetService("HttpService")

return function(studio: EviStudio)
	local toolbar = studio.plugin:CreateToolbar("Local data")
	local button = toolbar:CreateButton("Reset", "Delete everything that playtests saved", "")
	button.ClickableWhenViewportHidden = true

	button.Click:Connect(function()
		button:SetActive(false)
		HttpService:RequestAsync({ Url = studio.url .. "/datastore", Method = "DELETE" })
		print("Deleted the local data")
	end)

	return function()
		toolbar:Destroy()
	end
end
