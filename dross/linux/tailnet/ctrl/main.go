// A private control server (Tailscale's testcontrol), DERP relay and STUN server, for an isolated QEMU link.
package main

import (
	"context"
	"fmt"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"time"

	"tailscale.com/derp/derpserver"
	"tailscale.com/net/stunserver"
	"tailscale.com/tailcfg"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
)

func main() {
	ip := os.Args[1]
	authKey, err := os.ReadFile(os.Args[2])
	if err != nil {
		log.Fatal(err)
	}
	logf := func(f string, a ...any) { log.Printf(f, a...) }
	relay := derpserver.New(key.NewNode(), logf)
	listener, err := net.Listen("tcp4", net.JoinHostPort(ip, "8443"))
	if err != nil {
		log.Fatal(err)
	}
	server := httptest.NewUnstartedServer(derpserver.Handler(relay))
	server.Listener.Close()
	server.Listener = listener
	server.StartTLS()
	stun := stunserver.New(context.Background())
	if err := stun.Listen(net.JoinHostPort(ip, "3478")); err != nil {
		log.Fatal(err)
	}
	go stun.Serve()
	derpMap := &tailcfg.DERPMap{Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
		RegionID: 1, RegionCode: "sandbox", RegionName: "sandbox",
		Nodes: []*tailcfg.DERPNode{{Name: "s1", RegionID: 1, HostName: ip, IPv4: ip, IPv6: "none",
			STUNPort: 3478, DERPPort: 8443, InsecureForTests: true, STUNTestIP: ip}},
	}}}
	control := &testcontrol.Server{DERPMap: derpMap, RequireAuthKey: strings.TrimSpace(string(authKey)), MagicDNSDomain: "sandbox.ts.net",
		// MagicDNS, as a tailnet has it by default: a TUN client's tailscaled points the system resolver at 100.100.100.100.
		DNSConfig:        &tailcfg.DNSConfig{Proxied: true, Domains: []string{"sandbox.ts.net"}},
		AllNodesSameUser: true, AllOnline: true, Logf: logf}
	go func() {
		seen := 0
		for {
			time.Sleep(2 * time.Second)
			nodes := control.AllNodes()
			if len(nodes) != seen {
				seen = len(nodes)
				// A real control server wants a key once and then knows the node, which testcontrol doesn't. Both are in by
				// now and nothing is registering, so a node restarting finds what it would find on a real one.
				if seen == 2 {
					control.RequireAuthKey = ""
				}
				for _, n := range nodes {
					fmt.Printf("CTRL node %s id=%d addrs=%v key=%s\n", n.Name, n.ID, n.Addresses, n.Key.ShortString())
				}
			}
		}
	}()
	fmt.Println("CTRL serving", ip, "control :8080, DERP :8443, STUN :3478")
	log.Fatal(http.ListenAndServe(net.JoinHostPort(ip, "8080"), control))
}
