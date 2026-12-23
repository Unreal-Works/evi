local Button = require("./Button")
local Vide = require("@Vide")
local VideCharm = require("@VideCharm")
local appStore = require("@client/stores/appStore")
local inputStore = require("@client/stores/inputStore")
local px = require("@client/utils/px")
local usePreferredInput = require("@client/hooks/usePreferredInput")

local show = Vide.show
local useSignalState = VideCharm.useSignalState

local function HoldButton()
	return show(useSignalState(appStore.isReeling), function()
		local getPreferredInput = usePreferredInput()

		return Button({
			text = "HOLD",
			pressed = inputStore.holdRod,
			ref = inputStore.holdButton,
			position = function()
				return if getPreferredInput() == Enum.PreferredInput.Touch
					then px.udim2(1, -80, 0.5, 40)()
					else px.udim2(1, -80, 1, -80)()
			end,
		})
	end)
end

return HoldButton
