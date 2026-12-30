on run arguments
	tell application "Terminal"
		repeat with windowRef in windows
			repeat with tabRef in tabs of windowRef
				set isFound to false
				if tty of tabRef is item 2 of arguments then set isFound to true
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
