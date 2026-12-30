on run arguments
	tell application "iTerm"
		repeat with windowRef in windows
			repeat with tabRef in tabs of windowRef
				repeat with sessionRef in sessions of tabRef
					set isFound to false
					if tty of sessionRef is item 2 of arguments then set isFound to true
					if isFound then
						select tabRef
						select sessionRef
						set miniaturized of windowRef to false
						set index of windowRef to 1
						activate
						return "1"
					end if
				end repeat
			end repeat
		end repeat
	end tell
	return "0"
end run
