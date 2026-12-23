local Button = require("./Button")
local Vide = require("@Vide")
local VideCharm = require("@VideCharm")
local appStore = require("@client/stores/appStore")
local inputStore = require("@client/stores/inputStore")
local px = require("@client/utils/px")
local usePreferredInput = require("@client/hooks/usePreferredInput")
local useRod = require("@client/hooks/useRod")

local show = Vide.show
local useSignalState = VideCharm.useSignalState

local function CastButton()
	local getRod = useRod()
	local isFishing = useSignalState(appStore.isFishing)

	local function canCastRod()
		return getRod() ~= nil and not isFishing()
	end

	return show(canCastRod, function()
		local getPreferredInput = usePreferredInput()

		return Button({
			text = "CAST\nROD",
			pressed = inputStore.castRod,
			ref = inputStore.castButton,
			position = function()
				return if getPreferredInput() == Enum.PreferredInput.Touch
					then px.udim2(1, -80, 0.5, 40)()
					else px.udim2(1, -80, 1, -80)()
			end,
		})
	end)
end

return CastButton
