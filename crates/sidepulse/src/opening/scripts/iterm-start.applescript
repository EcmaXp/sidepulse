on run arguments
	set commandLine to item 2 of arguments
	tell application "iTerm"
		activate
		if (count of windows) = 0 then
			create window with default profile command commandLine
		else
			tell current window
				create tab with default profile command commandLine
			end tell
		end if
	end tell
	return "1"
end run
