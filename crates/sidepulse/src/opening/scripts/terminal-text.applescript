on run arguments
	tell application "Terminal"
		repeat with windowRef in windows
			repeat with tabRef in tabs of windowRef
				set isFound to false
				set tabTitle to ""
				set tabText to ""
				try
					set tabTitle to custom title of tabRef
				end try
				try
					set tabText to contents of tabRef
				end try
				repeat with wanted in rest of arguments
					if tabTitle contains (contents of wanted) or tabText contains (contents of wanted) then set isFound to true
				end repeat
				if isFound then
					set selected tab of windowRef to tabRef
					set miniaturized of windowRef to false
					set index of windowRef to 1
					activate
					return "1"
				end if
			end repeat
		end repeat
	end tell
	return "0"
end run
