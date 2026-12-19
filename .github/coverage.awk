# Turns the lcov file of `cargo llvm-cov` into the summary shown on a CI run's page: how many of
# the library's lines the tests reach, and the files with the most lines they do not.
#
# Tests are not counted. They sit at the end of the file they test, from `#[cfg(test)]` and
# `mod tests {` on, and nearly all of their lines run, so they would raise the figure.
#
# Run from the top folder of the repo: awk -f .github/coverage.awk lcov.info
BEGIN { FS = "[:,]" }

/^SF:/ {
    path = substr($0, 4)
    name = substr(path, index(path, "/src/") + 1)
    tests = 0
    n = 0
    before = ""
    while ((getline line < path) > 0) {
        n++
        if (before == "#[cfg(test)]" && line == "mod tests {") { tests = n; break }
        before = line
    }
    close(path)
    if (n == 0) { print "Cannot read " path > "/dev/stderr"; exit 1 }
}

/^DA:/ && (!tests || $2 < tests) {
    all++
    if ($3 > 0) reached++
    lines[name]++
    if ($3 == 0) missed[name]++
}

END {
    if (!all) { print "The coverage file names no lines." > "/dev/stderr"; exit 1 }
    printf "## Line coverage of the library: %.1f%%\n\n", 100 * reached / all
    printf "The Linux tests reach %d of %d lines. A report only: no run fails because of it.\n", reached, all
    print "Lines that only a phone test reaches count as not reached. Left out: the tests themselves, the"
    print "window program (`src/app/`) and code only Windows compiles.\n"
    print "| Most lines not reached | Not reached | Lines | Coverage |"
    print "|---|---:|---:|---:|"
    for (i = 0; i < 15; i++) {
        most = ""
        for (name in missed) if (most == "" || missed[name] > missed[most]) most = name
        if (most == "") break
        printf "| `%s` | %d | %d | %.1f%% |\n", most, missed[most], lines[most], 100 * (lines[most] - missed[most]) / lines[most]
        delete missed[most]
    }
}
