on run arguments
	if application "Ghostty" is not running then return "0"
	set wanted to rest of arguments
	tell application "Ghostty"
		set matches to {}
		repeat with windowRef in windows
			repeat with tabRef in tabs of windowRef
				repeat with terminalRef in terminals of tabRef
					set ttyName to (tty of terminalRef) as text
					if wanted contains ttyName then set end of matches to {windowRef, tabRef, terminalRef}
				end repeat
			end repeat
		end repeat
		if (count of matches) is not 1 then return "0"
		set {windowRef, tabRef, terminalRef} to item 1 of matches
		select tab tabRef
		focus terminalRef
		activate window windowRef
		activate
	end tell
	return "1"
end run
