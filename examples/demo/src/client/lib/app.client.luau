local Players = game:GetService("Players")

local App = require("@client/components/App")
local Inputs = require("@client/components/Inputs")
local Vide = require("@Vide")

local mount = Vide.mount

mount(App, Players.LocalPlayer.PlayerGui)
mount(Inputs, Players.LocalPlayer)
