local count = #workspace:GetDescendants()

print(count)
game:GetService("StudioTestService"):EndTest(`{count} parts`)
