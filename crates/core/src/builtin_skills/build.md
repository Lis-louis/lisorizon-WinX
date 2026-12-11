---
name: build
description: Guide for making a program, app, game or set of files from start to finish (作る・完成まで). Read it with use_skill when the user asks to create or build something in the work folder.
---
# Build it to the end

Do every step yourself with tools. Never paste code into the reply instead of saving it.

1. Plan: call update_plan with 3-6 short steps.
2. Folder: if the user named a folder (for example "make a folder X and put it inside"), call make_folder for it. Put all files inside it.
3. Write: call write_file with the WHOLE file (path relative to the work folder, e.g. "X/main.py"). One file per call.
4. Check: call run_command to run or test it.
   - Python: `python X/main.py`. If the program waits for keyboard input, test it by piping input, e.g. `"1`nno" | python X/main.py`, or run `python -m py_compile X/main.py`.
   - Read the output. If there is an error, fix the file with edit_file or write_file, then run it again.
5. After each step, call update_plan to mark it done.
6. Do not stop to ask "shall I continue?". Keep going until it runs without errors.
7. Finish with a short reply: the files you made, how to run it, and what you checked.
