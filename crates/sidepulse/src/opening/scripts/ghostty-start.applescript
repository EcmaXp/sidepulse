on run arguments
	set commandLine to item 2 of arguments
	tell application "Ghostty"
		set settings to new surface configuration
		set command of settings to commandLine
		set wait after command of settings to true
		new window with configuration settings
		activate
	end tell
	return "1"
end run
