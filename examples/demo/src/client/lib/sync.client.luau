local Players = game:GetService("Players")

local CharmSync = require("@CharmSync")
local appStore = require("@client/stores/appStore")
local fishingStore = require("@shared/stores/fishingStore")
local remotes = require("@shared/remotes")

CharmSync.client.addSignals({
	fishing = fishingStore.setFishers,
	[`account-{Players.LocalPlayer.Name}`] = appStore.setAccount,
})

remotes.patch.OnClientEvent:Connect(function(patches)
	CharmSync.client.patch(patches)
end)
