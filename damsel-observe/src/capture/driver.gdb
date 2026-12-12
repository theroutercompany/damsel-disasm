# damsel observe capture: gdb driver, version 1. See gdb_capture.py.
set logging file /dev/null
set logging redirect on
set logging enabled on
set $damsel_go = 1
python start()
python step()
while $damsel_go
  python resume()
  python step()
end
set logging enabled off
python finish()
quit
