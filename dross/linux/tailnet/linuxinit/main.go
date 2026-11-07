// PID 1 for the Linux guests: mounts, brings up lo and e1000 at the address in /etc/tailnet-ip, runs /test/suite.sh, powers off.
package main

import (
	"fmt"
	"net"
	"os"
	"os/exec"
	"strings"
	"unsafe"

	"golang.org/x/sys/unix"
)

func ifup(name string, ip []byte, mask []byte) {
	fd, _ := unix.Socket(unix.AF_INET, unix.SOCK_DGRAM, 0)
	defer unix.Close(fd)
	if ip != nil {
		var r [40]byte
		copy(r[:], name)
		r[16] = 2
		copy(r[20:], ip)
		unix.Syscall(unix.SYS_IOCTL, uintptr(fd), unix.SIOCSIFADDR, uintptr(unsafe.Pointer(&r)))
		var m [40]byte
		copy(m[:], name)
		m[16] = 2
		copy(m[20:], mask)
		unix.Syscall(unix.SYS_IOCTL, uintptr(fd), unix.SIOCSIFNETMASK, uintptr(unsafe.Pointer(&m)))
	}
	var f [40]byte
	copy(f[:], name)
	*(*uint16)(unsafe.Pointer(&f[16])) = unix.IFF_UP | unix.IFF_RUNNING
	_, _, e := unix.Syscall(unix.SYS_IOCTL, uintptr(fd), unix.SIOCSIFFLAGS, uintptr(unsafe.Pointer(&f)))
	fmt.Println("ifup", name, e)
}

func main() {
	for _, d := range []string{"/proc", "/sys", "/tmp", "/dev", "/run", "/var/lib/tailscale", "/root"} {
		os.MkdirAll(d, 0755)
	}
	unix.Mount("devtmpfs", "/dev", "devtmpfs", 0, "")
	unix.Mount("proc", "/proc", "proc", 0, "")
	unix.Mount("sysfs", "/sys", "sysfs", 0, "")
	unix.Mount("tmpfs", "/tmp", "tmpfs", 0, "")
	unix.Mount("tmpfs", "/run", "tmpfs", 0, "")
	if b, err := os.ReadFile("/e1000.ko"); err == nil {
		fmt.Println("e1000", unix.InitModule(b, ""))
	}
	ifup("lo", nil, nil)
	b, _ := os.ReadFile("/etc/tailnet-ip")
	ifup("eth0", net.ParseIP(strings.TrimSpace(string(b))).To4(), []byte{255, 255, 255, 0})
	c := exec.Command("/bin/sh", "/test/suite.sh")
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	c.Env = []string{"PATH=/usr/local/bin:/bin:/usr/bin:/usr/sbin", "HOME=/root"}
	fmt.Println("suite", c.Run())
	unix.Reboot(unix.LINUX_REBOOT_CMD_POWER_OFF)
}
