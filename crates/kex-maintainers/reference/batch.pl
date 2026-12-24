#!/usr/bin/env perl
# SPDX-License-Identifier: GPL-2.0-only
#
# Runs the kernel's scripts/get_maintainer.pl once per path, without paying
# for a new Perl process and a new read of MAINTAINERS each time.
#
# usage: batch.pl <get_maintainer.pl> [its options] < paths
#
# The script is loaded unchanged. One loop is placed just before the point
# where it starts to look at its file arguments: for each path on standard
# input the loop forks, and the child carries on through the rest of the
# script with that path as its only argument. MAINTAINERS and the options are
# therefore read by the script itself, once, and every answer comes from the
# script's own code.
#
# Output: for each path a line "\x01<path>", then whatever the script printed.
# A child that fails adds a line "\x02<wait status>".

use strict;
use warnings;

my $script = shift(@ARGV) or die "usage: $0 <get_maintainer.pl> [options] < paths\n";
open(my $in, '<', $script) or die "$0: $script: $!\n";
my $source = do { local $/; <$in> };
close($in);

my $marker = "## use the filenames on the command line or find the filenames in the patchfiles\n";
my $at = index($source, $marker);
die "$0: $script does not have the expected marker line\n" if ($at < 0);
die "$0: $script has the marker line more than once\n"
    if (index($source, $marker, $at + 1) >= 0);

my $loop = <<'EOT';
my @kex_paths = <STDIN>;
chomp(@kex_paths);
my $kex_child = 0;
foreach my $kex_path (@kex_paths) {
    STDOUT->flush();
    my $kex_pid = fork();
    die "fork: $!\n" if (!defined $kex_pid);
    if ($kex_pid == 0) {
	$kex_child = 1;
	@ARGV = ($kex_path);
	print("\x01$kex_path\n");
	last;
    }
    waitpid($kex_pid, 0);
    print("\x02$?\n") if ($? != 0);
}
exit(0) if (!$kex_child);
EOT

substr($source, $at, 0) = $loop;
$0 = $script;
eval $source;
die $@ if ($@);
