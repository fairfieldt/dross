// What Go programs need of the Linux interface, as tailscaled uses it. unix/probe runs this. Standard library only.
// usage: gocheck ADDRESS/PREFIX, what eth0 should have. Each check prints a line; the exit status is the failures.
package main

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"
	"unsafe"
)

const limit = 60 * time.Second

var failures int

func check(name string, f func() (string, error)) {
	type outcome struct {
		detail string
		err    error
	}
	done := make(chan outcome, 1)
	start := time.Now()
	go func() {
		detail, err := f()
		done <- outcome{detail, err}
	}()
	select {
	case o := <-done:
		if o.err != nil {
			failures++
			fmt.Printf("gocheck: FAIL %s: %v\n", name, o.err)
			return
		}
		fmt.Printf("gocheck: ok %s (%v) %s\n", name, time.Since(start).Round(time.Millisecond), o.detail)
	case <-time.After(limit):
		failures++
		fmt.Printf("gocheck: FAIL %s: nothing after %v\n", name, limit)
	}
}

func goroutines() (string, error) {
	const n = 20000
	var wg sync.WaitGroup
	c := make(chan int, 64)
	for i := 0; i < n; i++ {
		wg.Add(1)
		go func(i int) { defer wg.Done(); c <- i }(i)
	}
	sum := 0
	for i := 0; i < n; i++ {
		sum += <-c
	}
	wg.Wait()
	if sum != n*(n-1)/2 {
		return "", fmt.Errorf("sum %d", sum)
	}
	return fmt.Sprintf("GOMAXPROCS=%d", runtime.GOMAXPROCS(0)), nil
}

func timers() (string, error) {
	var wg sync.WaitGroup
	for i := 1; i <= 100; i++ {
		wg.Add(1)
		go func(i int) { defer wg.Done(); time.Sleep(time.Duration(i) * time.Millisecond) }(i)
	}
	start := time.Now()
	wg.Wait()
	if elapsed := time.Since(start); elapsed < 100*time.Millisecond {
		return "", fmt.Errorf("100 ms of sleep took %v", elapsed)
	}
	return "", nil
}

func collector() (string, error) {
	keep := make([][]byte, 1024)
	for i := 0; i < 100000; i++ {
		keep[i%1024] = make([]byte, 1024+i%4096)
	}
	runtime.GC()
	var stats runtime.MemStats
	runtime.ReadMemStats(&stats)
	if stats.NumGC == 0 {
		return "", fmt.Errorf("no collection")
	}
	return fmt.Sprintf("%d collections", stats.NumGC), nil
}

func signals() (string, error) {
	c := make(chan os.Signal, 1)
	signal.Notify(c, syscall.SIGHUP)
	defer signal.Stop(c)
	syscall.Kill(os.Getpid(), syscall.SIGHUP)
	select {
	case <-c:
		return "", nil
	case <-time.After(10 * time.Second):
		return "", fmt.Errorf("no signal")
	}
}

func program() (string, error) {
	out, err := exec.Command("/bin/sh", "-c", "echo from-child").CombinedOutput()
	if err != nil {
		return "", err
	}
	if strings.TrimSpace(string(out)) != "from-child" {
		return "", fmt.Errorf("output %q", out)
	}
	return "", nil
}

// As tailscaled keeps its state: a new file, private, on the disk, then renamed over the old one.
func stateFile() (string, error) {
	dir := os.TempDir()
	f, err := os.CreateTemp(dir, "gocheck.tmp")
	if err != nil {
		return "", err
	}
	defer os.Remove(f.Name())
	if _, err := f.Write(make([]byte, 16384)); err != nil {
		return "", err
	}
	if err := f.Chmod(0600); err != nil {
		return "", err
	}
	if err := f.Sync(); err != nil {
		return "", err
	}
	if err := f.Close(); err != nil {
		return "", err
	}
	state := filepath.Join(dir, "gocheck-state")
	defer os.Remove(state)
	if err := os.Rename(f.Name(), state); err != nil {
		return "", err
	}
	info, err := os.Stat(state)
	if err != nil {
		return "", err
	}
	if info.Mode().Perm() != 0600 || info.Size() != 16384 {
		return "", fmt.Errorf("mode %o, %d bytes", info.Mode().Perm(), info.Size())
	}
	return "", nil
}

func unixSocket() (string, error) {
	path := filepath.Join(os.TempDir(), fmt.Sprintf("gocheck-%d.sock", os.Getpid()))
	defer os.Remove(path)
	l, err := net.Listen("unix", path)
	if err != nil {
		return "", err
	}
	defer l.Close()
	go func() {
		c, err := l.Accept()
		if err == nil {
			defer c.Close()
			io.Copy(c, c)
		}
	}()
	c, err := net.Dial("unix", path)
	if err != nil {
		return "", err
	}
	defer c.Close()
	return roundTrip(c)
}

func roundTrip(c net.Conn) (string, error) {
	c.SetDeadline(time.Now().Add(20 * time.Second))
	if _, err := c.Write([]byte("ping")); err != nil {
		return "", err
	}
	b := make([]byte, 4)
	if _, err := io.ReadFull(c, b); err != nil {
		return "", err
	}
	if string(b) != "ping" {
		return "", fmt.Errorf("read %q", b)
	}
	return "", nil
}

// net.Interfaces is netlink: tailscaled exits without it.
func interfaces(want string) func() (string, error) {
	return func() (string, error) {
		list, err := net.Interfaces()
		if err != nil {
			return "", err
		}
		found := map[string]string{}
		for _, i := range list {
			addresses, err := i.Addrs()
			if err != nil {
				return "", err
			}
			for _, a := range addresses {
				found[a.String()] = i.Name
			}
			if i.Name == "eth0" && i.Flags&net.FlagUp == 0 {
				return "", fmt.Errorf("eth0 isn't up")
			}
		}
		if found["127.0.0.1/8"] != "lo" {
			return "", fmt.Errorf("no loopback in %v", found)
		}
		if found[want] != "eth0" {
			return "", fmt.Errorf("no %s on eth0 in %v", want, found)
		}
		return fmt.Sprint(found), nil
	}
}

func listener() (net.Listener, error) { return net.Listen("tcp4", "127.0.0.1:0") }

func echo(l net.Listener) {
	for {
		c, err := l.Accept()
		if err != nil {
			return
		}
		go func() { defer c.Close(); io.Copy(c, c) }()
	}
}

func tcpBytes() (string, error) {
	l, err := listener()
	if err != nil {
		return "", err
	}
	defer l.Close()
	const total = 8 << 20
	received := make(chan int64, 1)
	go func() {
		c, err := l.Accept()
		if err != nil {
			received <- -1
			return
		}
		defer c.Close()
		n, _ := io.Copy(io.Discard, c)
		received <- n
	}()
	c, err := net.Dial("tcp4", l.Addr().String())
	if err != nil {
		return "", err
	}
	if _, err := c.Write(make([]byte, total)); err != nil {
		return "", err
	}
	c.Close()
	if n := <-received; n != total {
		return "", fmt.Errorf("received %d of %d bytes", n, total)
	}
	return "", nil
}

// io.Copy from one TCP connection to another tries splice, and goes on only if that says EINVAL.
func proxying() (string, error) {
	back, err := listener()
	if err != nil {
		return "", err
	}
	defer back.Close()
	go echo(back)
	front, err := listener()
	if err != nil {
		return "", err
	}
	defer front.Close()
	go func() {
		c, err := front.Accept()
		if err != nil {
			return
		}
		defer c.Close()
		b, err := net.Dial("tcp4", back.Addr().String())
		if err != nil {
			return
		}
		defer b.Close()
		go io.Copy(b, c)
		io.Copy(c, b)
	}()
	c, err := net.Dial("tcp4", front.Addr().String())
	if err != nil {
		return "", err
	}
	defer c.Close()
	return roundTrip(c)
}

func udpPair() (*net.UDPConn, *net.UDPConn, error) {
	a, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		return nil, nil, err
	}
	b, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		a.Close()
		return nil, nil, err
	}
	return a, b, nil
}

func udpMessage() (string, error) {
	a, b, err := udpPair()
	if err != nil {
		return "", err
	}
	defer a.Close()
	defer b.Close()
	if _, err := a.WriteToUDP([]byte("ping"), b.LocalAddr().(*net.UDPAddr)); err != nil {
		return "", err
	}
	buffer := make([]byte, 16)
	b.SetReadDeadline(time.Now().Add(10 * time.Second))
	n, _, err := b.ReadFromUDP(buffer)
	if err != nil {
		return "", err
	}
	if string(buffer[:n]) != "ping" {
		return "", fmt.Errorf("read %q", buffer[:n])
	}
	return "", nil
}

const (
	sysRecvmmsg = 299
	sysSendmmsg = 307
)

type mmsghdr struct {
	header syscall.Msghdr
	length uint32
	_      uint32
}

func rawFd(c *net.UDPConn) (int, func(), error) {
	f, err := c.File()
	if err != nil {
		return 0, nil, err
	}
	return int(f.Fd()), func() { f.Close() }, nil
}

// x/net's ReadBatch and WriteBatch, as tailscaled's magicsock calls them: its UDP receive path ends without these.
func manyMessages() (string, error) {
	a, b, err := udpPair()
	if err != nil {
		return "", err
	}
	defer a.Close()
	defer b.Close()
	from, closeFrom, err := rawFd(a)
	if err != nil {
		return "", err
	}
	defer closeFrom()
	to, closeTo, err := rawFd(b)
	if err != nil {
		return "", err
	}
	defer closeTo()
	destination := b.LocalAddr().(*net.UDPAddr)
	var name syscall.RawSockaddrInet4
	name.Family = syscall.AF_INET
	name.Port = uint16(destination.Port)<<8 | uint16(destination.Port)>>8
	copy(name.Addr[:], destination.IP.To4())
	words := []string{"one", "three", "fives"}
	out := make([]mmsghdr, len(words))
	vectors := make([]syscall.Iovec, len(words))
	for i, word := range words {
		bytes := []byte(word)
		vectors[i].Base = &bytes[0]
		vectors[i].SetLen(len(bytes))
		out[i].header.Name = (*byte)(unsafe.Pointer(&name))
		out[i].header.Namelen = uint32(unsafe.Sizeof(name))
		out[i].header.Iov = &vectors[i]
		out[i].header.Iovlen = 1
	}
	sent, _, errno := syscall.Syscall6(sysSendmmsg, uintptr(from), uintptr(unsafe.Pointer(&out[0])), uintptr(len(out)), 0, 0, 0)
	if errno != 0 {
		return "", fmt.Errorf("sendmmsg: %v", errno)
	}
	if int(sent) != len(words) {
		return "", fmt.Errorf("sendmmsg sent %d", sent)
	}
	in := make([]mmsghdr, 4)
	inVectors := make([]syscall.Iovec, 4)
	buffers := make([][32]byte, 4)
	for i := range in {
		inVectors[i].Base = &buffers[i][0]
		inVectors[i].SetLen(32)
		in[i].header.Iov = &inVectors[i]
		in[i].header.Iovlen = 1
	}
	got := 0
	deadline := time.Now().Add(10 * time.Second)
	for got < len(words) && time.Now().Before(deadline) {
		n, _, errno := syscall.Syscall6(sysRecvmmsg, uintptr(to), uintptr(unsafe.Pointer(&in[got])), uintptr(len(in)-got), syscall.MSG_DONTWAIT, 0, 0)
		if errno == syscall.EAGAIN {
			time.Sleep(time.Millisecond)
			continue
		}
		if errno != 0 {
			return "", fmt.Errorf("recvmmsg: %v", errno)
		}
		got += int(n)
	}
	if got != len(words) {
		return "", fmt.Errorf("recvmmsg got %d of %d", got, len(words))
	}
	for i, word := range words {
		if text := string(buffers[i][:in[i].length]); text != word {
			return "", fmt.Errorf("message %d is %q", i, text)
		}
	}
	return "", nil
}

func httpsRoundTrip() (string, error) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return "", err
	}
	template := x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "gocheck.test"}, DNSNames: []string{"gocheck.test"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour), IsCA: true, BasicConstraintsValid: true}
	certificate, err := x509.CreateCertificate(rand.Reader, &template, &template, &key.PublicKey, key)
	if err != nil {
		return "", err
	}
	keyBytes, err := x509.MarshalECPrivateKey(key)
	if err != nil {
		return "", err
	}
	pair, err := tls.X509KeyPair(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: certificate}),
		pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: keyBytes}))
	if err != nil {
		return "", err
	}
	parsed, err := x509.ParseCertificate(certificate)
	if err != nil {
		return "", err
	}
	roots := x509.NewCertPool()
	roots.AddCert(parsed)
	l, err := listener()
	if err != nil {
		return "", err
	}
	defer l.Close()
	const size = 1 << 20
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write(make([]byte, size)) })}
	go server.Serve(tls.NewListener(l, &tls.Config{Certificates: []tls.Certificate{pair}}))
	defer server.Close()
	client := &http.Client{Timeout: 30 * time.Second, Transport: &http.Transport{TLSClientConfig: &tls.Config{RootCAs: roots, ServerName: "gocheck.test"}}}
	response, err := client.Get("https://" + l.Addr().String() + "/")
	if err != nil {
		return "", err
	}
	defer response.Body.Close()
	n, err := io.Copy(io.Discard, response.Body)
	if err != nil {
		return "", err
	}
	if n != size {
		return "", fmt.Errorf("%d bytes", n)
	}
	return "", nil
}

func main() {
	if len(os.Args) != 2 {
		fmt.Println("usage: gocheck ADDRESS/PREFIX")
		os.Exit(2)
	}
	check("goroutines", goroutines)
	check("timers", timers)
	check("collector", collector)
	check("signals", signals)
	check("programs", program)
	check("state file", stateFile)
	check("Unix socket", unixSocket)
	check("interfaces", interfaces(os.Args[1]))
	check("TCP bytes", tcpBytes)
	check("copying between sockets", proxying)
	check("UDP message", udpMessage)
	check("recvmmsg and sendmmsg", manyMessages)
	check("HTTPS", httpsRoundTrip)
	fmt.Printf("gocheck: done, %d failed\n", failures)
	if failures != 0 {
		os.Exit(1)
	}
}
