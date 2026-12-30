on run arguments
	tell application "iTerm"
		repeat with windowRef in windows
			repeat with tabRef in tabs of windowRef
				repeat with sessionRef in sessions of tabRef
					set isFound to false
					set sessionName to ""
					set sessionText to ""
					try
						set sessionName to name of sessionRef
					end try
					try
						set sessionText to contents of sessionRef
					end try
					repeat with wanted in rest of arguments
						if sessionName contains (contents of wanted) or sessionText contains (contents of wanted) then set isFound to true
					end repeat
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
