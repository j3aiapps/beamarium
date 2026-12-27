# Stands in for the core. Says hello, answers open_workspace with no projects, then exits
# with status 1 after FAKE_CORE_LIFE seconds. Exits 2 without replying unless the request is
# exactly the open_workspace for FAKE_CORE_ROOT. With FAKE_CORE_SILENT set, it appends its pid
# to that file and never says hello. With FAKE_CORE_TOOLCHAIN set, it then answers one
# toolchain_env request for FAKE_CORE_ROOT with OTP major 29. With FAKE_CORE_PROCS set, it
# instead answers one procs request with an empty list for the same id and node.
use strict;
use IO::Socket::UNIX;
use JSON::PP;

if (my $pids = $ENV{FAKE_CORE_SILENT}) {
    open(my $f, ">>", $pids) or die "open $pids: $!";
    print $f "$$\n";
    close $f;
    sleep 60;
    exit 1;
}

my $s = IO::Socket::UNIX->new(Peer => $ENV{BEAMARIUM_SOCKET}) or die "connect: $!";
sub send_frame { my $body = shift; print $s pack("N", length $body), $body; $s->flush; }

send_frame(qq({"os_pid":$$,"type":"hello"}));
read($s, my $len, 4) == 4 or exit 1;
my $n = unpack("N", $len);
read($s, my $body, $n) == $n or exit 1;
my $root = JSON::PP->new->allow_nonref->encode($ENV{FAKE_CORE_ROOT});
$body =~ /\A\{"id":(\d+),"root":\Q$root\E,"type":"open_workspace"\}\z/
    or die "bad open_workspace request: $body";
send_frame(qq({"id":$1,"projects":[],"root":$root,"type":"workspace"}));
if ($ENV{FAKE_CORE_TOOLCHAIN}) {
    read($s, $len, 4) == 4 or exit 1;
    $n = unpack("N", $len);
    read($s, $body, $n) == $n or exit 1;
    $body =~ /\A\{"id":(\d+),"project":\Q$root\E,"type":"toolchain_env"\}\z/
        or die "bad toolchain_env request: $body";
    send_frame(qq({"env":{"PATH":"/otp/bin"},"id":$1,"otp_major":29,"project":$root,"type":"toolchain"}));
}
if ($ENV{FAKE_CORE_PROCS}) {
    read($s, $len, 4) == 4 or exit 1;
    $n = unpack("N", $len);
    read($s, $body, $n) == $n or exit 1;
    $body =~ /\A\{"id":(\d+),"limit":100,"node":"(\w+\@\w+)","project":\Q$root\E,"sort":"memory","type":"procs"\}\z/
        or die "bad procs request: $body";
    send_frame(qq({"project":$root,"state":{"state":"stopped"},"type":"node"}));
    send_frame(qq({"error":null,"id":$1,"node":"$2","project":$root,"rows":[],"sort":"memory","total":0,"type":"proc_list"}));
}
select(undef, undef, undef, $ENV{FAKE_CORE_LIFE});
exit 1;
