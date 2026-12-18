//! Guard for the clap definition of `damsel-cli`: what an argv parses to,
//! and what clap rejects. `cli_help_stability` pins the help text; this test
//! pins parsing. The table holds, for every subcommand, the argv with only
//! the required arguments (all defaults), argvs that set every flag and every
//! possible value, and the errors clap enforces. `every_definition_has_a_case`
//! fails when a subcommand, a flag, a possible value or a rule has no case.

use assert_cmd::Command as Process;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, Command};
use damsel_cli::{clap_command, parse_to_debug};

const BIN: &str = "damsel-cli";
const NO_ARGUMENTS: &str = "(no arguments)";

/// One argv per line, without the program name, split at whitespace.
/// `(no arguments)` is the empty argv. A line that starts with `#` is a
/// comment, except `# rejected`: clap must reject the lines from there to the
/// next blank line and accept the others.
const CASES: &str = r#"
# top level and the global flags
--format json --pretty info path
info path --format json --pretty
info path --format text
--format json cache --pretty info cache
# rejected
(no arguments)
no-such-command
--no-such-flag
--pretty
info path --format yaml
info path --format
info path --pretty=yes

# doctor
doctor
doctor --check all --require-status supported
doctor --check macho-analysis --require-status supported-with-degraded-features
doctor --check fixture-rebuild
doctor --check fixture-drift-check
doctor --check bench-compile
doctor --check bench-runtime
# rejected
doctor --check nope
doctor --require-status nope
doctor --require-status supported
doctor --check
doctor --no-such-flag
doctor extra

# info
info path
# rejected
info
info path --no-such-flag
info path extra

# sections
sections path
sections path --exec --segment segment --name name --sort address
sections path --sort name
sections path --sort size
sections path --sort=size --name=name
# rejected
sections
sections path --sort nope
sections path --sort
sections path --sort name --sort size
sections path --exec --exec
sections path --executable-only
sections path --no-such-flag
sections path extra

# symbols
symbols path
symbols path --defined --global --section section --name name --sort address
symbols path --sort name
symbols path --sort size
symbols path --name name --regex --ignore-case
symbols path --name name -i
symbols path --name name --smart-case
symbols path --name name -S --regex
symbols path --name name --raw-names
# rejected
symbols
symbols path -i -S
symbols path --ignore-case --smart-case
symbols path --sort nope
symbols path --no-such-flag
symbols path extra

# imports
imports path
imports path --dylib dylib --name name --lazy --weak --resolved --sort address
imports path --sort dylib
imports path --sort name
# rejected
imports
imports path --sort nope
imports path --no-such-flag
imports path extra

# relocs
relocs path
relocs path --section section --sort address
relocs path --sort section
relocs path --sort size
# rejected
relocs
relocs path --sort nope
relocs path --no-such-flag
relocs path extra

# dyld
dyld path
dyld path --dylibs --rpaths --exports --function-starts --bindings --stubs --helpers --name name --dylib dylib --source chained-fixup --binding-kind lazy --stub-kind lazy --export-kind regular --export-flag weak-definition --ordinal 7 --sort address
dyld path --source indirect-symbol --binding-kind non-lazy --stub-kind non-lazy --export-kind reexport --export-flag reexport --sort name
dyld path --source stub --binding-kind chained-fixup --export-kind resolver --export-flag stub-and-resolver --sort dylib
dyld path --source other --export-kind stub-and-resolver --export-flag thread-local --sort source
dyld path --export-kind weak-definition --export-flag absolute
dyld path --export-kind absolute
dyld path --export-kind thread-local
dyld path --export-kind unknown
# rejected
dyld
dyld path --source nope
dyld path --binding-kind nope
dyld path --stub-kind nope
dyld path --export-kind nope
dyld path --export-flag nope
dyld path --ordinal nope
dyld path --sort nope
dyld path --no-such-flag
dyld path extra

# slices
slices path
# rejected
slices
slices path --no-such-flag
slices path extra

# kernelcache
kernelcache path
kernelcache path --entry entry
# rejected
kernelcache
kernelcache path --no-such-flag
kernelcache path extra

# codesign
codesign path
# rejected
codesign
codesign path --no-such-flag
codesign path extra

# headers
headers path
# rejected
headers
headers path --no-such-flag
headers path extra

# swift
swift path
swift path --name name
# rejected
swift
swift path --no-such-flag
swift path extra

# objc
objc path
objc path --detail summary --owner owner --name-source runtime --selector-source direct --category-source runtime-list
objc path --detail classes --name-source pointer-table --selector-source relative --category-source symbol-synthesis
objc path --detail protocols --name-source legacy-pool --selector-source legacy-pool --category-source symbol-synthesis-with-lists
objc path --detail categories --name-source unresolved --selector-source unresolved
objc path --detail methods
objc path --detail properties
objc path --detail ivars
objc path --detail all
# rejected
objc
objc path --detail nope
objc path --name-source nope
objc path --selector-source nope
objc path --category-source nope
objc path --no-such-flag
objc path extra

# disasm
disasm path --symbol symbol
disasm path --symbol symbol --count 7 --limit 8 --bytes 9 --from 0x1000 --to 0X2000 --no-annotations --show-references --show-values --analysis
disasm path --swift-symbol swift_symbol
disasm path --addr 4096
disasm path --addr 0x100003f00
disasm path --section section
disasm path --objc-selector selector --objc-owner Owner
disasm path --objc-selector selector --objc-owner Owner --objc-method-kind instance
disasm path --objc-selector selector --objc-owner Owner --objc-method-kind class
disasm path --symbol symbol --summary
disasm path --function main_entry
disasm path --function -[Speaker-init] --no-annotations --show-references
disasm path --at 0x1f00
disasm path --at main_entry+0x10 --count 8
disasm path --symbol symbol --objc-owner Owner
# rejected
disasm
disasm --symbol symbol
disasm path
disasm path --symbol symbol --swift-symbol swift_symbol
disasm path --symbol symbol --addr 4096
disasm path --symbol symbol --section section
disasm path --symbol symbol --objc-selector selector --objc-owner Owner
disasm path --swift-symbol swift_symbol --addr 4096
disasm path --swift-symbol swift_symbol --section section
disasm path --swift-symbol swift_symbol --objc-selector selector --objc-owner Owner
disasm path --addr 4096 --section section
disasm path --addr 4096 --objc-selector selector --objc-owner Owner
disasm path --section section --objc-selector selector --objc-owner Owner
disasm path --objc-selector selector
disasm path --objc-owner Owner
disasm path --objc-method-kind class
disasm path --symbol symbol --objc-method-kind class
disasm path --addr nope
disasm path --addr 0xzz
disasm path --symbol symbol --objc-method-kind nope
disasm path --symbol symbol --count nope
disasm path --symbol symbol --limit nope
disasm path --symbol symbol --bytes nope
disasm path --symbol symbol --from nope
disasm path --symbol symbol --to nope
disasm path --symbol symbol --no-such-flag
disasm path --symbol symbol extra
disasm path --function main_entry --at 0x1f00
disasm path --function main_entry --symbol symbol
disasm path --at 0x1f00 --addr 4096
disasm path --symbol symbol --at 0x1f00
disasm path --swift-symbol swift_symbol --function main_entry
disasm path --swift-symbol swift_symbol --at 0x1f00
disasm path --addr 4096 --function main_entry
disasm path --section section --function main_entry
disasm path --section section --at 0x1f00
disasm path --objc-selector selector --objc-owner Owner --function main_entry
disasm path --objc-selector selector --objc-owner Owner --at 0x1f00
disasm path --function
disasm path --at

# ui
ui
ui --port 65535 --no-open
ui --project path
# rejected
ui --port nope
ui --port 65536
ui --no-such-flag
ui extra

# analyze
analyze path
analyze path --image selector --refresh
# rejected
analyze
analyze path --no-such-flag
analyze path extra

# project (needs a subcommand)
# rejected
project
project no-such-command
project --no-such-flag

# project show
project show project
# rejected
project show
project show project --no-such-flag
project show project extra

# project export
project export project
project export project --out out
# rejected
project export
project export project --no-such-flag
project export project extra

# index
index project
index project --force
# rejected
index
index project --force=yes
index project --no-such-flag
index project extra

# functions
functions project
functions project --name name --limit 7
functions project --name name --regex --ignore-case
functions project --name name -i
functions project --raw-names
functions project --name name --smart-case
functions project --name name -S --regex
# rejected
functions
functions project -i -S
functions project --ignore-case --smart-case
functions project --limit nope
functions project --limit -1
functions project --no-such-flag
functions project extra

# recon
recon path
# rejected
recon
recon path --no-such-flag
recon path extra

# identify
identify project
identify project --threshold 0.25 --corpus corpus
# rejected
identify
identify project --threshold nope
identify project --no-such-flag
identify project extra

# corpus-export
corpus-export project --out out --library library
# rejected
corpus-export
corpus-export --out out --library library
corpus-export project --library library
corpus-export project --out out
corpus-export project --out out --library library --no-such-flag
corpus-export project --out out --library library extra

# trace
trace project --function function
trace project --function function --set reg=value --set reg=value1 --writes-to addr --register-at reg:step --budget 7
# rejected
trace
trace --function function
trace project
trace project --function function --budget nope
trace project --function function --no-such-flag
trace project --function function extra

# frida
frida project
frida project --class class --class class1 --duration 4096 --max-calls 8
# rejected
frida
frida project --duration nope
frida project --duration 0x10
frida project --max-calls nope
frida project --no-such-flag
frida project extra

# debug
debug project --function function
debug project --function function --registers registers --registers registers1 --persist
# rejected
debug
debug --function function
debug project
debug project --function function --no-such-flag
debug project --function function extra

# emulate
emulate project --function function
emulate project --function function --set reg=value --set reg=value1 --budget 7
# rejected
emulate
emulate --function function
emulate project
emulate project --function function --budget nope
emulate project --function function --no-such-flag
emulate project --function function extra

# type
type project
type project --struct struct --field fields --field fields1 --bind reg=struct --bind reg=struct1 --list --import-dwarf
# rejected
type
type project --fields fields
type project --no-such-flag
type project extra

# refine
refine project
refine project --apply --llm
# rejected
refine
refine project --no-such-flag
refine project extra

# query
query project
query project --from source --to sink --callers-of callee --taint-from tainted --taint-to reached
query project --callees-of caller --depth 3 --max-nodes 50
# rejected
query
query project --no-such-flag
query project extra
query project --depth
query project --depth nope
query project --max-nodes
query project --max-nodes -1

# callgraph
callgraph project --root main
callgraph project --root main --depth 3 --direction callers --max-nodes 50 --dot
callgraph project --root main --direction callees
# rejected
callgraph
callgraph project
callgraph --root main
callgraph project --root main --direction sideways
callgraph project --root main --depth nope
callgraph project --root main --max-nodes nope
callgraph project --root main --no-such-flag
callgraph project --root main extra

# match
match left right
match left right --transfer --fuzzy --threshold 0.25 --actor actor
# rejected
match
match left
match left right --threshold nope
match left right --no-such-flag
match left right extra

# timeline
timeline
timeline one
timeline projects projects1
# rejected
timeline --no-such-flag

# diff
diff left right
diff left right --markdown --html --port --pseudocode
# rejected
diff
diff left
diff left right --no-such-flag
diff left right extra

# serve
serve
serve --project project
# rejected
serve --no-such-flag
serve extra

# batch
batch --inputs inputs --out out
batch --inputs inputs --out out --fail-fast
# rejected
batch
batch --out out
batch --inputs inputs
batch --inputs inputs --out out --no-such-flag
batch --inputs inputs --out out extra

# decompile
decompile project
decompile project --function function --all --out out --assert reg=value --assert reg=value1 --addresses
# rejected
decompile
decompile project --no-such-flag
decompile project extra

# summary
summary project --function function
summary project --function function --markdown
# rejected
summary
summary --function function
summary project
summary project --function function --no-such-flag
summary project --function function extra

# search
search project query
search project query --kind kind --limit 7
search project query --kind function,comment,tag
search project query --regex --ignore-case
search project query -i
search project query --raw-names
search project query --smart-case
search project query -S --regex
# rejected
search
search project query -i -S
search project query --ignore-case --smart-case
search project
search project query --limit nope
search project query --no-such-flag
search project query extra

# annotate
annotate project
annotate project --function target --rename rename --comment comment --tag tag --list
annotate project --undo
annotate project --at place --rename rename --comment comment --tag tag
annotate project --list --kind rename --kind comment --kind tag --value text --actor actor --function target
annotate project --rename-regex pattern --to template --apply --max-changes 7
annotate project --rename-regex pattern --to -
annotate project --export file
annotate project --export -
annotate project --import file --apply --max-changes 1000000
annotate project --import file --skip-duplicates --apply
# rejected
annotate
annotate project --no-such-flag
annotate project extra
annotate project --at place --function target
annotate project --at place --list
annotate project --at place --undo
annotate project --undo --function target
annotate project --undo --rename rename
annotate project --undo --comment comment
annotate project --undo --tag tag
annotate project --skip-duplicates
annotate project --rename-regex pattern --to template --skip-duplicates
annotate project --list --skip-duplicates
annotate project --list --kind nope
annotate project --kind rename
annotate project --value text
annotate project --actor name
annotate project --rename-regex pattern
annotate project --to template
annotate project --rename-regex pattern --to template --list
annotate project --rename-regex pattern --to template --function target
annotate project --export file --import file
annotate project --rename-regex pattern --import file
annotate project --export file --list
annotate project --import file --rename rename
annotate project --apply
annotate project --max-changes 5
annotate project --function target --rename rename --apply
annotate project --import file --max-changes 0
annotate project --import file --max-changes 1000001
annotate project --import file --max-changes many

# import-symbols
import-symbols project file --from csv
import-symbols project file --from idc --apply --max-changes 7
import-symbols project file --from csv --skip-duplicates
# rejected
import-symbols
import-symbols project
import-symbols project file
import-symbols project file --from xml
import-symbols project file --from csv --max-changes 0
import-symbols project file --from csv --no-such-flag
import-symbols project file extra --from csv

# strings
strings project
strings project --name name --class class --min-len 7 --limit 8
strings project --name name --regex --ignore-case
strings project --name name -i
strings project --name name --smart-case
strings project --name name -S --regex
# rejected
strings
strings project -i -S
strings project --ignore-case --smart-case
strings project --min-len nope
strings project --limit nope
strings project --no-such-flag
strings project extra

# xrefs
xrefs project
xrefs project --to 4096 --from 4097 --kind kind --limit 9
xrefs project --to 0x1000 --from 0X2000
xrefs project --from 0x1000 --kind call,data --exclude-kind branch,import
# rejected
xrefs
xrefs project --to nope
xrefs project --from nope
xrefs project --limit nope
xrefs project --no-such-flag
xrefs project extra

# cache (needs a subcommand)
# rejected
cache
cache no-such-command
cache --no-such-flag

# cache index
cache index cache
cache index cache --symbols
# rejected
cache index
cache index cache --no-such-flag
cache index cache extra

# cache a2s
cache a2s cache 4096
cache a2s cache 0x180000000
# rejected
cache a2s
cache a2s cache
cache a2s cache nope
cache a2s cache 4096 --no-such-flag
cache a2s cache 4096 extra

# cache s2a
cache s2a cache name
cache s2a cache name --limit 7
# rejected
cache s2a
cache s2a cache
cache s2a cache name --limit nope
cache s2a cache name --no-such-flag
cache s2a cache name extra

# cache info
cache info cache
# rejected
cache info
cache info cache --no-such-flag
cache info cache extra

# cache images
cache images cache
cache images cache --name name --limit 7 --sort address
cache images cache --sort name
# rejected
cache images
cache images cache --limit nope
cache images cache --sort nope
cache images cache --no-such-flag
cache images cache extra

# cache image
cache image cache image
# rejected
cache image
cache image cache
cache image cache image --no-such-flag
cache image cache image extra

# cache exports
cache exports cache image
cache exports cache image --name name --kind regular --flag weak-definition --sort name
cache exports cache image --kind reexport --flag reexport --sort address
cache exports cache image --kind resolver --flag stub-and-resolver
cache exports cache image --kind stub-and-resolver --flag thread-local
cache exports cache image --kind weak-definition --flag absolute
cache exports cache image --kind absolute
cache exports cache image --kind thread-local
cache exports cache image --kind unknown
# rejected
cache exports
cache exports cache
cache exports cache image --kind nope
cache exports cache image --flag nope
cache exports cache image --sort nope
cache exports cache image --no-such-flag
cache exports cache image extra

# cache lookup-address
cache lookup-address cache 4096
# rejected
cache lookup-address
cache lookup-address cache
cache lookup-address cache nope
cache lookup-address cache 4096 --no-such-flag
cache lookup-address cache 4096 extra

# cache resolve-symbol
cache resolve-symbol cache symbol
cache resolve-symbol cache symbol --image image --limit 7
# rejected
cache resolve-symbol
cache resolve-symbol cache
cache resolve-symbol cache symbol --limit nope
cache resolve-symbol cache symbol --no-such-flag
cache resolve-symbol cache symbol extra

# cache image-deps
cache image-deps cache image
cache image-deps cache image --kind internal --limit 7
cache image-deps cache image --kind external
cache image-deps cache image --kind all
# rejected
cache image-deps
cache image-deps cache
cache image-deps cache image --kind nope
cache image-deps cache image --limit nope
cache image-deps cache image --no-such-flag
cache image-deps cache image extra

# cache dependents
cache dependents cache image
cache dependents cache image --limit 7
# rejected
cache dependents
cache dependents cache
cache dependents cache image --limit nope
cache dependents cache image --no-such-flag
cache dependents cache image extra

# cache symbol-providers
cache symbol-providers cache symbol
cache symbol-providers cache symbol --image image --limit 7
# rejected
cache symbol-providers
cache symbol-providers cache
cache symbol-providers cache symbol --limit nope
cache symbol-providers cache symbol --no-such-flag
cache symbol-providers cache symbol extra

# cache symbol-importers
cache symbol-importers cache symbol
cache symbol-importers cache symbol --image image --limit 7
# rejected
cache symbol-importers
cache symbol-importers cache
cache symbol-importers cache symbol --limit nope
cache symbol-importers cache symbol --no-such-flag
cache symbol-importers cache symbol extra

# cache reexports
cache reexports cache image
cache reexports cache image --name name --limit 7
# rejected
cache reexports
cache reexports cache
cache reexports cache image --limit nope
cache reexports cache image --no-such-flag
cache reexports cache image extra

# cache sections
cache sections cache image
cache sections cache image --exec --segment segment --name name --sort address
cache sections cache image --sort name
cache sections cache image --sort size
# rejected
cache sections
cache sections cache
cache sections cache image --sort nope
cache sections cache image --no-such-flag
cache sections cache image extra

# cache symbols
cache symbols cache image
cache symbols cache image --defined --global --section section --name name --sort address
cache symbols cache image --sort name
cache symbols cache image --sort size
# rejected
cache symbols
cache symbols cache
cache symbols cache image --sort nope
cache symbols cache image --no-such-flag
cache symbols cache image extra

# cache imports
cache imports cache image
cache imports cache image --dylib dylib --name name --lazy --weak --resolved --sort address
cache imports cache image --sort dylib
cache imports cache image --sort name
# rejected
cache imports
cache imports cache
cache imports cache image --sort nope
cache imports cache image --no-such-flag
cache imports cache image extra

# cache dyld
cache dyld cache image
cache dyld cache image --dylibs --rpaths --exports --function-starts --bindings --stubs --helpers --name name --dylib dylib --source chained-fixup --binding-kind lazy --stub-kind lazy --export-kind regular --export-flag weak-definition --ordinal 7 --sort address
cache dyld cache image --source indirect-symbol --binding-kind non-lazy --stub-kind non-lazy --export-kind reexport --export-flag reexport --sort name
cache dyld cache image --source stub --binding-kind chained-fixup --export-kind resolver --export-flag stub-and-resolver --sort dylib
cache dyld cache image --source other --export-kind stub-and-resolver --export-flag thread-local --sort source
cache dyld cache image --export-kind weak-definition --export-flag absolute
cache dyld cache image --export-kind absolute
cache dyld cache image --export-kind thread-local
cache dyld cache image --export-kind unknown
# rejected
cache dyld
cache dyld cache
cache dyld cache image --source nope
cache dyld cache image --binding-kind nope
cache dyld cache image --stub-kind nope
cache dyld cache image --export-kind nope
cache dyld cache image --export-flag nope
cache dyld cache image --ordinal nope
cache dyld cache image --sort nope
cache dyld cache image --no-such-flag
cache dyld cache image extra

# cache objc
cache objc cache image
cache objc cache image --detail summary --owner owner --name-source runtime --selector-source direct --category-source runtime-list
cache objc cache image --detail classes --name-source pointer-table --selector-source relative --category-source symbol-synthesis
cache objc cache image --detail protocols --name-source legacy-pool --selector-source legacy-pool --category-source symbol-synthesis-with-lists
cache objc cache image --detail categories --name-source unresolved --selector-source unresolved
cache objc cache image --detail methods
cache objc cache image --detail properties
cache objc cache image --detail ivars
cache objc cache image --detail all
# rejected
cache objc
cache objc cache
cache objc cache image --detail nope
cache objc cache image --name-source nope
cache objc cache image --selector-source nope
cache objc cache image --category-source nope
cache objc cache image --no-such-flag
cache objc cache image extra

# cache disasm
cache disasm cache image --symbol symbol
cache disasm cache image --symbol symbol --count 7 --limit 8 --bytes 9 --from 0x1000 --to 0X2000 --no-annotations --show-references --show-values --analysis
cache disasm cache image --swift-symbol swift_symbol
cache disasm cache image --addr 4096
cache disasm cache image --addr 0x100003f00
cache disasm cache image --section section
cache disasm cache image --objc-selector selector --objc-owner Owner
cache disasm cache image --objc-selector selector --objc-owner Owner --objc-method-kind instance
cache disasm cache image --objc-selector selector --objc-owner Owner --objc-method-kind class
cache disasm cache image --symbol symbol --summary
cache disasm cache image --symbol symbol --objc-owner Owner
# rejected
cache disasm
cache disasm --symbol symbol
cache disasm cache --symbol symbol
cache disasm cache image
cache disasm cache image --symbol symbol --swift-symbol swift_symbol
cache disasm cache image --symbol symbol --addr 4096
cache disasm cache image --symbol symbol --section section
cache disasm cache image --symbol symbol --objc-selector selector --objc-owner Owner
cache disasm cache image --swift-symbol swift_symbol --addr 4096
cache disasm cache image --swift-symbol swift_symbol --section section
cache disasm cache image --swift-symbol swift_symbol --objc-selector selector --objc-owner Owner
cache disasm cache image --addr 4096 --section section
cache disasm cache image --addr 4096 --objc-selector selector --objc-owner Owner
cache disasm cache image --section section --objc-selector selector --objc-owner Owner
cache disasm cache image --objc-selector selector
cache disasm cache image --objc-owner Owner
cache disasm cache image --objc-method-kind class
cache disasm cache image --symbol symbol --objc-method-kind class
cache disasm cache image --addr nope
cache disasm cache image --addr 0xzz
cache disasm cache image --symbol symbol --objc-method-kind nope
cache disasm cache image --symbol symbol --count nope
cache disasm cache image --symbol symbol --limit nope
cache disasm cache image --symbol symbol --bytes nope
cache disasm cache image --symbol symbol --from nope
cache disasm cache image --symbol symbol --to nope
cache disasm cache image --symbol symbol --no-such-flag
cache disasm cache image --symbol symbol extra

# observe (needs a subcommand)
# rejected
observe
observe no-such-command
observe --no-such-flag

# observe snapshot
observe snapshot 4242
observe snapshot 4242 --project project --project other
# rejected
observe snapshot
observe snapshot nope
observe snapshot -1
observe snapshot 4294967296
observe snapshot 4242 --project
observe snapshot 4242 --no-such-flag
observe snapshot 4242 extra

# observe check
observe check
# rejected
observe check --no-such-flag
observe check extra

# observe trace
observe trace -- /bin/true
observe trace --syscalls memory,files -- /bin/true arg
observe trace --syscalls memory --syscalls network -- /bin/true
observe trace --project project --project other -- /bin/true
observe trace --keep logs -- /bin/true
observe trace --timeline 0 -- /bin/true
observe trace --import logs/trace
observe trace --import logs/trace --project project --timeline 5
observe trace --import logs/trace --page-size 4096
observe trace --import logs/trace --page-size 16384
observe trace --import logs/trace --page-size 65536
observe trace --import logs/trace --unwinder libunwind
observe trace --import logs/trace --unwinder libdw
# rejected
observe trace
observe trace /bin/true
observe trace --import logs/trace -- /bin/true
observe trace --import logs/trace --keep logs
observe trace --import logs/trace --syscalls memory
observe trace --timeline -1 -- /bin/true
observe trace --timeline nope -- /bin/true
observe trace --keep -- /bin/true
observe trace --import logs/trace --page-size 5000
observe trace --page-size 4096
observe trace --page-size 4096 -- /bin/true
observe trace --import logs/trace --unwinder gdb
observe trace --unwinder libdw
observe trace --unwinder libdw -- /bin/true
observe trace --no-such-flag -- /bin/true

# observe perf
observe perf -- /bin/true
observe perf -- /bin/true arg
observe perf --frequency 1 -- /bin/true
observe perf --frequency 20000 -- /bin/true
observe perf --call-graph frame_pointers -- /bin/true
observe perf --call-graph off -- /bin/true
observe perf --max-seconds 3600 -- /bin/true
observe perf --project project --project other -- /bin/true
observe perf --keep data -- /bin/true
observe perf --top 0 -- /bin/true
observe perf --perf /usr/lib/linux-tools/6.8.0-155-generic/perf -- /bin/true
observe perf --import data/perf.data
observe perf --import data/perf.data --project project --top 5 --max-seconds 10 --perf perf
# rejected
observe perf
observe perf /bin/true
observe perf --import data/perf.data -- /bin/true
observe perf --import data/perf.data --keep data
observe perf --import data/perf.data --frequency 99
observe perf --import data/perf.data --call-graph off
observe perf --frequency 0 -- /bin/true
observe perf --frequency 20001 -- /bin/true
observe perf --frequency nope -- /bin/true
observe perf --call-graph dwarf -- /bin/true
observe perf --max-seconds 0 -- /bin/true
observe perf --max-seconds 3601 -- /bin/true
observe perf --top -1 -- /bin/true
observe perf --top nope -- /bin/true
observe perf --keep -- /bin/true
observe perf --no-such-flag -- /bin/true

# resolve
resolve project expr
resolve project -[Speaker-init]
resolve project -4
resolve project --not-a-flag
# rejected
resolve
resolve project
resolve project expr extra
resolve project expr --no-such-flag

# at
at project expr
at project -[Speaker-init]
# rejected
at
at project
at project expr extra
at project expr --no-such-flag

# inspect
inspect project target
inspect project target --limit 7
inspect project -[Speaker-init] --limit 7
inspect project --limit 7 target
# rejected
inspect
inspect project
inspect project --limit 7
inspect project target --limit
inspect project target --limit nope
inspect project target --limit 7 --limit 8
inspect project target extra
inspect project target --no-such-flag

# hexdump
hexdump project place
hexdump project place --len 64
hexdump project -4
hexdump project --len 64 place
# rejected
hexdump
hexdump project
hexdump project place --len
hexdump project place --len nope
hexdump project place --len -1
hexdump project place --len 1 --len 2
hexdump project place extra
hexdump project place --no-such-flag

# explain
explain project place
explain project -[Speaker-init]
# rejected
explain
explain project
explain project place extra
explain project place --no-such-flag
"#;

struct Case {
    argv: Vec<&'static str>,
    listed_as_rejected: bool,
    /// The `Debug` text of the parsed value, or the clap error.
    result: Result<String, clap::Error>,
}

impl Case {
    fn line(&self) -> String {
        let words: Vec<&str> = std::iter::once(BIN)
            .chain(self.argv.iter().copied())
            .collect();
        words.join(" ")
    }

    fn accepted_with(&self, flag: &str) -> bool {
        self.result.is_ok() && self.argv.contains(&flag)
    }

    fn rejected_as(&self, kinds: &[ErrorKind], needle: &str) -> bool {
        match &self.result {
            Ok(_) => false,
            Err(error) => {
                kinds.contains(&error.kind()) && error.render().to_string().contains(needle)
            }
        }
    }
}

fn cases() -> Vec<Case> {
    let mut listed_as_rejected = false;
    let mut cases = Vec::new();
    for line in CASES.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            listed_as_rejected = line == "# rejected";
            continue;
        }
        let argv: Vec<&str> = if line == NO_ARGUMENTS {
            Vec::new()
        } else {
            line.split_whitespace().collect()
        };
        let with_program: Vec<&str> = std::iter::once(BIN).chain(argv.iter().copied()).collect();
        let result = parse_to_debug(&with_program).map(|debug| hide_args_wrapper(&debug));
        cases.push(Case {
            argv,
            listed_as_rejected,
            result,
        });
    }
    cases
}

/// A command's arguments may live in a struct of their own: the variant
/// `Sections { .. }` may be written `Sections(SectionsArgs { .. })`. Both
/// hold the same fields, so the second form is printed as the first. Only a
/// struct named `<Variant>Args` directly under `command:` is unwrapped, and
/// nothing else is rewritten.
fn hide_args_wrapper(debug: &str) -> String {
    let lines: Vec<&str> = debug.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.starts_with("    command: "))
        .expect("the parsed value has a `command` field");
    let Some(variant) = lines[at]
        .strip_prefix("    command: ")
        .and_then(|rest| rest.strip_suffix('('))
    else {
        return debug.to_string();
    };
    let end = lines.len() - 3;
    assert_eq!(lines[at + 1], format!("        {variant}Args {{"));
    assert_eq!(lines[end..], ["        },", "    ),", "}"]);
    let mut out: Vec<String> = lines[..at].iter().map(|line| line.to_string()).collect();
    out.push(format!("    command: {variant} {{"));
    for line in &lines[at + 2..end] {
        out.push(
            line.strip_prefix("    ")
                .expect("indented field")
                .to_string(),
        );
    }
    out.push("    },".to_string());
    out.push("}".to_string());
    out.join("\n")
}

#[test]
fn same_argv_same_parse() {
    let mut out = String::new();
    for case in cases() {
        assert_eq!(
            case.result.is_err(),
            case.listed_as_rejected,
            "{}",
            case.line()
        );
        out.push_str(&format!("$ {}\n", case.line()));
        match &case.result {
            Ok(debug) => out.push_str(&format!("{debug}\n")),
            Err(error) => out.push_str(&format!(
                "{:?}, exit code {}\n{}",
                error.kind(),
                error.exit_code(),
                error.render()
            )),
        }
        out.push('\n');
    }
    insta::assert_snapshot!("parse", out);
}

/// The table is parsed in-process. For every rejected argv the real binary
/// must exit with the same code and print the same text on stderr.
#[test]
fn rejected_argv_matches_the_binary() {
    for case in cases() {
        let Err(error) = &case.result else { continue };
        assert!(error.use_stderr(), "{}", case.line());
        let output = Process::cargo_bin(BIN)
            .expect("binary exists")
            .args(&case.argv)
            .output()
            .expect("run the binary");
        let seen = (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        );
        let expected = (
            Some(error.exit_code()),
            error.render().to_string(),
            String::new(),
        );
        assert_eq!(seen, expected, "{}", case.line());
    }
}

fn flags(arg: &Arg) -> Vec<String> {
    let longs = arg
        .get_long()
        .into_iter()
        .chain(arg.get_all_aliases().unwrap_or_default());
    let shorts = arg
        .get_short()
        .into_iter()
        .chain(arg.get_all_short_aliases().unwrap_or_default());
    longs
        .map(|long| format!("--{long}"))
        .chain(shorts.map(|short| format!("-{short}")))
        .collect()
}

fn possible_values(arg: &Arg) -> Vec<String> {
    if !arg.get_action().takes_values() {
        return Vec::new();
    }
    let values = arg.get_possible_values();
    values
        .iter()
        .map(|value| value.get_name().to_string())
        .collect()
}

/// A value parser that can reject a value: an enum, a number or a function.
fn rejects_values(arg: &Arg) -> bool {
    arg.get_action().takes_values()
        && format!("{:?}", arg.get_value_parser()).starts_with("ValueParser::other")
}

const BAD_VALUE: [ErrorKind; 2] = [ErrorKind::InvalidValue, ErrorKind::ValueValidation];

/// What every argument needs, whatever command it belongs to.
fn check_argument(arg: &Arg, cases: &[&Case], name: &str, missing: &mut Vec<String>) {
    let shown = arg.to_string();
    for flag in flags(arg) {
        if !cases.iter().any(|case| case.accepted_with(&flag)) {
            missing.push(format!("{name}: no accepted argv with {flag}"));
        }
        for value in possible_values(arg) {
            let pair = [flag.as_str(), value.as_str()];
            if !cases
                .iter()
                .any(|case| case.result.is_ok() && case.argv.windows(2).any(|w| w == pair))
            {
                missing.push(format!("{name}: no accepted argv with {flag} {value}"));
            }
        }
        if matches!(arg.get_action(), ArgAction::Append)
            && !cases.iter().any(|case| {
                case.result.is_ok() && case.argv.iter().filter(|token| **token == flag).count() > 1
            })
        {
            missing.push(format!("{name}: no accepted argv that repeats {flag}"));
        }
    }
    if rejects_values(arg)
        && !cases
            .iter()
            .any(|case| case.rejected_as(&BAD_VALUE, &format!("for '{shown}'")))
    {
        missing.push(format!("{name}: no rejected value for {shown}"));
    }
    // clap lists each missing argument on a line of its own.
    let listed = format!("\n  {shown}\n");
    if arg.is_required_set()
        && !cases
            .iter()
            .any(|case| case.rejected_as(&[ErrorKind::MissingRequiredArgument], &listed))
    {
        missing.push(format!("{name}: no argv without the required {shown}"));
    }
}

fn check_command(
    path: &mut Vec<String>,
    command: &Command,
    all: &[Case],
    missing: &mut Vec<String>,
) {
    let name = if path.is_empty() {
        BIN.to_string()
    } else {
        path.join(" ")
    };
    // The cases of a command start with its path and do not continue into a subcommand.
    let cases: Vec<&Case> = all
        .iter()
        .filter(|case| {
            case.argv.len() >= path.len()
                && case
                    .argv
                    .iter()
                    .zip(path.iter())
                    .all(|(token, part)| token == part)
                && !case
                    .argv
                    .get(path.len())
                    .is_some_and(|next| command.find_subcommand(next).is_some())
        })
        .collect();
    let own_arguments = command
        .get_arguments()
        // clap's own `--help` and `--version` print and exit; `cli_release_surface`
        // covers `--version`.
        .filter(|arg| {
            arg.get_id() != "help"
                && arg.get_id() != "version"
                && (path.is_empty() || !arg.is_global_set())
        });
    if command.has_subcommands() {
        let none = [ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand];
        if !cases
            .iter()
            .any(|case| case.argv.len() == path.len() && case.rejected_as(&none, ""))
        {
            missing.push(format!("{name}: no argv without a subcommand"));
        }
        if !cases
            .iter()
            .any(|case| case.rejected_as(&[ErrorKind::InvalidSubcommand], ""))
        {
            missing.push(format!("{name}: no argv with an unknown subcommand"));
        }
        // Global arguments are defined once, at the top; any command's cases count.
        let everything: Vec<&Case> = all.iter().collect();
        for arg in own_arguments {
            check_argument(arg, &everything, &name, missing);
        }
        for sub in command
            .get_subcommands()
            .filter(|sub| sub.get_name() != "help")
        {
            path.push(sub.get_name().to_string());
            check_command(path, sub, all, missing);
            path.pop();
        }
        return;
    }
    if !cases.iter().any(|case| case.result.is_ok()) {
        missing.push(format!("{name}: no accepted argv"));
    }
    if !cases
        .iter()
        .any(|case| case.rejected_as(&[ErrorKind::UnknownArgument], "'--no-such-flag'"))
    {
        missing.push(format!("{name}: no argv with an unknown flag"));
    }
    for arg in own_arguments {
        check_argument(arg, &cases, &name, missing);
    }
    for group in command.get_groups() {
        let members: Vec<String> = command
            .get_arguments()
            .filter(|arg| group.get_args().any(|id| id == arg.get_id()))
            .flat_map(|arg| arg.get_long().map(|long| format!("--{long}")))
            .collect();
        let uses = |case: &Case, flag: &String| case.argv.contains(&flag.as_str());
        if group.is_required_set()
            && !cases.iter().any(|case| {
                case.rejected_as(&[ErrorKind::MissingRequiredArgument], "")
                    && !members.iter().any(|flag| uses(case, flag))
            })
        {
            missing.push(format!(
                "{name}: no argv without the required group {}",
                group.get_id()
            ));
        }
        if group.clone().is_multiple() {
            continue;
        }
        for (index, first) in members.iter().enumerate() {
            for second in &members[index + 1..] {
                if !cases.iter().any(|case| {
                    case.rejected_as(&[ErrorKind::ArgumentConflict], "")
                        && uses(case, first)
                        && uses(case, second)
                }) {
                    missing.push(format!("{name}: no argv with both {first} and {second}"));
                }
            }
        }
    }
}

/// Walks the clap definition and requires, for each command: an accepted
/// argv and an unknown flag; for each flag and each alias an accepted argv;
/// for each possible value an accepted argv; for each repeatable option an
/// argv that repeats it; for each value parser that can fail a rejected
/// value; for each required argument and required group an argv without it;
/// for each pair of an exclusive group an argv with both. clap does not
/// expose `requires`, so those cases are in the table without a check here.
#[test]
fn every_definition_has_a_case() {
    let mut command = clap_command();
    command.build();
    let mut missing = Vec::new();
    check_command(&mut Vec::new(), &command, &cases(), &mut missing);
    assert!(
        missing.is_empty(),
        "cases to add to the table:\n{}",
        missing.join("\n")
    );
}
