// Test client and server for an isolated tailnet: round trips and throughput through tailscaled's SOCKS5, and SSH.
package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/binary"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"

	"golang.org/x/crypto/ssh"
)

func die(a ...any) {
	fmt.Println(append([]any{"SBX FAIL"}, a...)...)
	os.Exit(1)
}

func serve(addr string) {
	l, err := net.Listen("tcp4", addr)
	if err != nil {
		die(err)
	}
	for {
		c, err := l.Accept()
		if err != nil {
			die(err)
		}
		go func() {
			defer c.Close()
			b := make([]byte, 64<<10)
			if _, err := io.ReadFull(c, b[:1]); err != nil {
				return
			}
			switch b[0] {
			case 'e':
				io.Copy(c, c)
			case 's':
				io.Copy(io.Discard, c)
			case 'r':
				for {
					if _, err := c.Write(b); err != nil {
						return
					}
				}
			}
		}()
	}
}

func socks(proxy, target string) (net.Conn, error) {
	// "direct": no proxy, as with a TUN device, where the name is MagicDNS's.
	if proxy == "direct" {
		return net.DialTimeout("tcp4", target, 10*time.Second)
	}
	host, ps, err := net.SplitHostPort(target)
	if err != nil {
		return nil, err
	}
	port, _ := strconv.Atoi(ps)
	c, err := net.DialTimeout("tcp4", proxy, 5*time.Second)
	if err != nil {
		return nil, err
	}
	c.SetDeadline(time.Now().Add(30 * time.Second))
	c.Write([]byte{5, 1, 0})
	b := make([]byte, 2)
	if _, err := io.ReadFull(c, b); err != nil {
		return nil, err
	}
	r := append([]byte{5, 1, 0, 3, byte(len(host))}, host...)
	r = binary.BigEndian.AppendUint16(r, uint16(port))
	c.Write(r)
	h := make([]byte, 10)
	if _, err := io.ReadFull(c, h); err != nil {
		return nil, fmt.Errorf("SOCKS reply: %w", err)
	}
	if h[1] != 0 {
		return nil, fmt.Errorf("SOCKS reply code %d", h[1])
	}
	c.SetDeadline(time.Time{})
	return c, nil
}

func quant(v []time.Duration) string {
	sort.Slice(v, func(i, j int) bool { return v[i] < v[j] })
	return fmt.Sprintf("n=%d p50=%v p90=%v p99=%v max=%v", len(v), v[len(v)/2], v[len(v)*9/10], v[len(v)*99/100], v[len(v)-1])
}

func echoTest(proxy, target string) {
	s := time.Now()
	c, err := socks(proxy, target)
	if err != nil {
		die("socks", target, err)
	}
	fmt.Printf("SBX socks connected to %s in %v\n", target, time.Since(s))
	c.Write([]byte{'e'})
	b := make([]byte, 64)
	var rtt []time.Duration
	for i := 0; i < 500; i++ {
		t := time.Now()
		c.Write(b)
		c.SetReadDeadline(time.Now().Add(10 * time.Second))
		if _, err := io.ReadFull(c, b); err != nil {
			die("echo", i, err)
		}
		rtt = append(rtt, time.Since(t))
	}
	c.Close()
	fmt.Printf("SBX RESULT socks-echo 64B via %s %s\n", target, quant(rtt))
}

func socksTest(proxy, target string, secs time.Duration) {
	echoTest(proxy, target)
	buf := make([]byte, 64<<10)
	for _, dir := range []string{"send", "recv"} {
		c, err := socks(proxy, target)
		if err != nil {
			die("socks", dir, err)
		}
		var n uint64
		s := time.Now()
		if dir == "send" {
			c.Write([]byte{'s'})
			for time.Since(s) < secs {
				c.SetWriteDeadline(time.Now().Add(10 * time.Second))
				m, err := c.Write(buf)
				n += uint64(m)
				if err != nil {
					fmt.Println("SBX write:", err)
					break
				}
			}
		} else {
			c.Write([]byte{'r'})
			for time.Since(s) < secs {
				c.SetReadDeadline(time.Now().Add(10 * time.Second))
				m, err := c.Read(buf)
				n += uint64(m)
				if err != nil {
					fmt.Println("SBX read:", err)
					break
				}
			}
		}
		d := time.Since(s)
		fmt.Printf("SBX RESULT socks-%s %.1f Mbit/s, %d MiB in %v\n", dir, float64(n)*8/1e6/d.Seconds(), n>>20, d)
		c.Close()
	}
}

func sshTest(proxy, target, keyFile, hostPub string) {
	kb, err := os.ReadFile(keyFile)
	if err != nil {
		die(err)
	}
	signer, err := ssh.ParsePrivateKey(kb)
	if err != nil {
		die("key", err)
	}
	hb, err := os.ReadFile(hostPub)
	if err != nil {
		die(err)
	}
	host, _, _, _, err := ssh.ParseAuthorizedKey(hb)
	if err != nil {
		die("hostkey", err)
	}
	s := time.Now()
	c, err := socks(proxy, target)
	if err != nil {
		die("socks", target, err)
	}
	conn, chans, reqs, err := ssh.NewClientConn(c, target, &ssh.ClientConfig{User: "root", Auth: []ssh.AuthMethod{ssh.PublicKeys(signer)},
		HostKeyCallback: ssh.FixedHostKey(host), Timeout: 30 * time.Second})
	if err != nil {
		die("ssh handshake", err)
	}
	cl := ssh.NewClient(conn, chans, reqs)
	fmt.Printf("SBX ssh authenticated to %s, server %q, host key %s, in %v\n", target, conn.ServerVersion(), ssh.FingerprintSHA256(host), time.Since(s))
	run := func(cmd string, in io.Reader) (string, time.Duration, error) {
		ss, err := cl.NewSession()
		if err != nil {
			return "", 0, err
		}
		defer ss.Close()
		if in != nil {
			ss.Stdin = in
		}
		t := time.Now()
		o, err := ss.CombinedOutput(cmd)
		return string(o), time.Since(t), err
	}
	o, d, err := run("echo ran-on-$(uname -r); cat /proc/self/status | grep -m1 Name; touch /tmp/ssh-ran", nil)
	fmt.Printf("SBX ssh exec err=%v in %v: %s\n", err, d, strings.ReplaceAll(strings.TrimSpace(o), "\n", " | "))
	var rtt []time.Duration
	for i := 0; i < 10; i++ {
		_, d, err := run("true", nil)
		if err != nil {
			die("exec", err)
		}
		rtt = append(rtt, d)
	}
	fmt.Printf("SBX RESULT ssh-exec-true %s\n", quant(rtt))
	const size = 16 << 20
	_, d, err = run("cat > /dev/null", io.LimitReader(zero{}, size))
	fmt.Printf("SBX RESULT ssh-upload %.1f Mbit/s, %d MiB in %v err=%v\n", float64(size)*8/1e6/d.Seconds(), size>>20, d, err)
	ss, err := cl.NewSession()
	if err != nil {
		die(err)
	}
	p, _ := ss.StdoutPipe()
	t := time.Now()
	ss.Start(fmt.Sprintf("dd if=/dev/zero bs=65536 count=%d 2>/dev/null", size/65536))
	n, err := io.Copy(io.Discard, p)
	d = time.Since(t)
	fmt.Printf("SBX RESULT ssh-download %.1f Mbit/s, %d MiB in %v err=%v\n", float64(n)*8/1e6/d.Seconds(), n>>20, d, err)
	ss.Close()
	run("touch /tmp/ssh-done", nil)
	cl.Close()
}

// httpsServe answers every request with 1 MiB, for a native client to fetch across the tailnet.
func httpsServe(addr, certFile, keyFile string) {
	l, err := net.Listen("tcp4", addr)
	if err != nil {
		die(err)
	}
	body := make([]byte, 1<<20)
	die(http.ServeTLS(l, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write(body) }), certFile, keyFile))
}

// mkcert writes ca.pem, and leaf.pem and leaf.key for name, into dir: test credentials, for this link only.
func mkcert(dir, name string) {
	write := func(file, kind string, der []byte) {
		if err := os.WriteFile(filepath.Join(dir, file), pem.EncodeToMemory(&pem.Block{Type: kind, Bytes: der}), 0600); err != nil {
			die(err)
		}
	}
	caKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		die(err)
	}
	ca := x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "tailnet test"}, IsCA: true, BasicConstraintsValid: true,
		KeyUsage: x509.KeyUsageCertSign, NotBefore: time.Now().Add(-48 * time.Hour), NotAfter: time.Now().Add(10 * 24 * time.Hour)}
	caDER, err := x509.CreateCertificate(rand.Reader, &ca, &ca, &caKey.PublicKey, caKey)
	if err != nil {
		die(err)
	}
	write("ca.pem", "CERTIFICATE", caDER)
	leafKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		die(err)
	}
	leaf := x509.Certificate{SerialNumber: big.NewInt(2), Subject: pkix.Name{CommonName: name}, DNSNames: []string{name}, KeyUsage: x509.KeyUsageDigitalSignature,
		ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}, NotBefore: ca.NotBefore, NotAfter: ca.NotAfter}
	leafDER, err := x509.CreateCertificate(rand.Reader, &leaf, &ca, &leafKey.PublicKey, caKey)
	if err != nil {
		die(err)
	}
	write("leaf.pem", "CERTIFICATE", leafDER)
	keyDER, err := x509.MarshalECPrivateKey(leafKey)
	if err != nil {
		die(err)
	}
	write("leaf.key", "EC PRIVATE KEY", keyDER)
}

type zero struct{}

func (zero) Read(b []byte) (int, error) {
	for i := range b {
		b[i] = 0
	}
	return len(b), nil
}

func main() {
	switch os.Args[1] {
	case "serve":
		serve(os.Args[2])
	case "echo":
		echoTest(os.Args[2], os.Args[3])
	case "https":
		httpsServe(os.Args[2], os.Args[3], os.Args[4])
	case "mkcert":
		mkcert(os.Args[2], os.Args[3])
	case "socks":
		secs, _ := time.ParseDuration(os.Args[4])
		socksTest(os.Args[2], os.Args[3], secs)
	case "ssh":
		sshTest(os.Args[2], os.Args[3], os.Args[4], os.Args[5])
	case "dnsloop":
		dnsLoop(os.Args[2], os.Args[3], os.Args[4], os.Args[5:])
	case "dhcpd":
		delay, _ := time.ParseDuration(os.Args[5])
		dhcpServe(os.Args[2], os.Args[3], os.Args[4], delay)
	}
}

// dhcpServe is a DHCP server for one client on this machine's link, which starts answering only DELAY after it starts:
// the client boots, and starts its programs, before it has an address. It offers ADDRESS/24 with ROUTER as the router
// and DNS as the name server, for a day, to whoever asks.
func dhcpServe(address, router, dns string, delay time.Duration) {
	ip := func(s string) []byte { return net.ParseIP(s).To4() }
	time.Sleep(delay)
	// Bound to eth0: with no default route, the broadcast answers have nowhere else to go. Without don't-fragment, as
	// dnsmasq sends them: netd's DHCP client passes over a frame that has it.
	lc := net.ListenConfig{Control: func(_, _ string, c syscall.RawConn) error {
		var err error
		c.Control(func(fd uintptr) {
			err = syscall.SetsockoptString(int(fd), syscall.SOL_SOCKET, syscall.SO_BINDTODEVICE, "eth0")
			if err == nil {
				err = syscall.SetsockoptInt(int(fd), syscall.IPPROTO_IP, syscall.IP_MTU_DISCOVER, syscall.IP_PMTUDISC_DONT)
			}
		})
		return err
	}}
	pc, err := lc.ListenPacket(context.Background(), "udp4", ":67")
	if err != nil {
		die("dhcpd", err)
	}
	conn := pc.(*net.UDPConn)
	fmt.Println("SBX DHCP serving", address, "after", delay)
	buf := make([]byte, 1500)
	for {
		n, _, err := conn.ReadFromUDP(buf)
		if err != nil {
			die("dhcpd", err)
		}
		p := buf[:n]
		if n < 240 || p[0] != 1 || binary.BigEndian.Uint32(p[236:240]) != 0x63825363 {
			continue
		}
		kind := byte(0)
		for i := 240; i+1 < n && p[i] != 255; i += 2 + int(p[i+1]) {
			if p[i] == 53 && i+2 < n {
				kind = p[i+2]
			}
		}
		var answer byte
		switch kind {
		case 1:
			answer = 2 // DISCOVER: OFFER
		case 3:
			answer = 5 // REQUEST: ACK
		default:
			continue
		}
		out := make([]byte, 240, 300)
		out[0], out[1], out[2] = 2, 1, 6
		copy(out[4:8], p[4:8])     // xid
		copy(out[10:12], p[10:12]) // flags
		copy(out[16:20], ip(address))
		copy(out[20:24], ip(router))
		copy(out[28:44], p[28:44]) // chaddr
		binary.BigEndian.PutUint32(out[236:240], 0x63825363)
		out = append(out, 53, 1, answer, 54, 4)
		out = append(out, ip(router)...)
		out = append(out, 1, 4, 255, 255, 255, 0, 3, 4)
		out = append(out, ip(router)...)
		out = append(out, 6, 4)
		out = append(out, ip(dns)...)
		out = append(out, 51, 4, 0, 1, 0x51, 0x80, 255)
		if _, err := conn.WriteToUDP(out, &net.UDPAddr{IP: net.IPv4bcast, Port: 68}); err != nil {
			die("dhcpd", err)
		}
		fmt.Println("SBX DHCP", map[byte]string{2: "offered", 5: "acknowledged"}[answer], address)
	}
}

// dnsLoop looks NAME up at SERVER (host:port, UDP) once a second, each with a 2 s limit, until the file STOP exists. It
// reports each miss as it happens, a count every 10 s, and a summary. On the first miss of a run of them it runs the
// command given after STOP, if any, and prints its output (tailscaled's goroutines, to see where they wait).
func dnsLoop(server, name, stop string, onMiss []string) {
	r := &net.Resolver{PreferGo: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		var d net.Dialer
		return d.DialContext(ctx, "udp4", server)
	}}
	n, miss, streak := 0, 0, 0
	var worst time.Duration
	start := time.Now()
	for {
		if _, err := os.Stat(stop); err == nil {
			break
		}
		t := time.Now()
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		_, err := r.LookupIP(ctx, "ip4", name)
		cancel()
		d := time.Since(t)
		n++
		if err != nil {
			miss++
			streak++
			fmt.Printf("SBX DNS miss %d at %.1fs after %v: %v\n", n, time.Since(start).Seconds(), d.Round(time.Millisecond), err)
			if streak == 1 && len(onMiss) > 0 {
				out, _ := exec.Command(onMiss[0], onMiss[1:]...).CombinedOutput()
				for _, line := range strings.Split(string(out), "\n") {
					fmt.Println("SBX DNS-G", line)
				}
			}
		} else {
			if streak > 0 {
				fmt.Printf("SBX DNS answered again at %.1fs after %d misses\n", time.Since(start).Seconds(), streak)
			}
			streak = 0
			worst = max(worst, d)
			if d > 500*time.Millisecond {
				fmt.Printf("SBX DNS slow %d at %.1fs: %v\n", n, time.Since(start).Seconds(), d.Round(time.Millisecond))
			}
		}
		if n%10 == 0 {
			fmt.Printf("SBX DNS %d lookups, %d missed\n", n, miss)
		}
		time.Sleep(time.Second - min(d, time.Second))
	}
	fmt.Printf("SBX RESULT dns-loop n=%d miss=%d slowest-answer=%v over %.0fs\n", n, miss, worst.Round(time.Millisecond), time.Since(start).Seconds())
}
