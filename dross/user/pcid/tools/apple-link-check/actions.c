/* CPU fixture. pcie-selected.h contains only macro lines from pinned upstream. */
#include <stdint.h>
#include <stdio.h>
#include "pcie-selected.h"
#include "pci-selected.h"
struct action { unsigned phy, offset, set, clear, direct; };
static const struct action actions[] = {
    {0, PORT_APPCLK, PORT_APPCLK_EN, 0, 0},
    {1, PHY_LANE_CTL, PHY_LANE_CTL_CFGACC, 0, 0},
    {1, PHY_LANE_CFG, PHY_LANE_CFG_REFCLK0REQ, 0, 0},
    {1, PHY_LANE_CFG, PHY_LANE_CFG_REFCLK1REQ, 0, 0},
    {1, PHY_LANE_CTL, 0, PHY_LANE_CTL_CFGACC, 0},
    {1, PHY_LANE_CFG, PHY_LANE_CFG_REFCLKEN, 0, 0},
    {0, PORT_REFCLK, PORT_REFCLK_EN, 0, 0},
    {0, PORT_PERST, PORT_PERST_OFF, 0, 0},
    {0, PORT_REFCLK, 0, PORT_REFCLK_CGDIS, 0},
    {0, PORT_APPCLK, 0, PORT_APPCLK_CGDIS, 0},
    {0, PORT_LTSSMCTL, PORT_LTSSMCTL_START, 0, 1},
};
int main(void) {
    const uint32_t olds[] = {0, UINT32_MAX, 0xa55a0123};
    for (unsigned i = 0; i < sizeof(olds)/sizeof(*olds); ++i)
        for (unsigned j = 0; j < sizeof(actions)/sizeof(*actions); ++j) {
            const struct action *a = &actions[j];
            uint32_t value = a->direct ? a->set : (olds[i] & ~a->clear) | a->set;
            printf("%u,%u,%u,%u\n", a->phy, a->offset, olds[i], value);
        }
    const uint32_t masks[] = {
        PORT_APPCLK_EN | PORT_APPCLK_CGDIS,
        PHY_LANE_CTL_CFGACC,
        PHY_LANE_CFG_REFCLK0REQ | PHY_LANE_CFG_REFCLK1REQ | PHY_LANE_CFG_REFCLKEN,
        PHY_LANE_CFG_REFCLK0REQ | PHY_LANE_CFG_REFCLK1REQ | PHY_LANE_CFG_REFCLKEN,
        PHY_LANE_CTL_CFGACC,
        PHY_LANE_CFG_REFCLK0REQ | PHY_LANE_CFG_REFCLK1REQ | PHY_LANE_CFG_REFCLKEN,
        PORT_REFCLK_EN | PORT_REFCLK_CGDIS,
        PORT_PERST_OFF,
        PORT_REFCLK_EN | PORT_REFCLK_CGDIS,
        PORT_APPCLK_EN | PORT_APPCLK_CGDIS,
        0, /* no inferred START persistence; real LINKSTS must prove training */
    };
    for (unsigned i = 0; i < sizeof(masks)/sizeof(*masks); ++i)
        printf("mask,%u\n", masks[i]);
    const uint32_t bus_olds[] = {0, 0x01000000, 0xa5000000, 0xff000000};
    for (unsigned i = 0; i < sizeof(bus_olds)/sizeof(*bus_olds); ++i) {
        const uint32_t before = bus_olds[i];
        const uint32_t value = (before & PCI_SEC_LATENCY_TIMER_MASK)
            | (UINT32_C(0) & PCI_PRIMARY_BUS_MASK)
            | ((UINT32_C(1) << (8 * (PCI_SECONDARY_BUS - PCI_PRIMARY_BUS))) & PCI_SECONDARY_BUS_MASK)
            | ((UINT32_C(1) << (8 * (PCI_SUBORDINATE_BUS - PCI_PRIMARY_BUS))) & PCI_SUBORDINATE_BUS_MASK);
        printf("bus,2,%u,%u,%u,%u\n", PCI_PRIMARY_BUS, before, value, UINT32_MAX);
    }
    printf("audit,%u,%u,%u\n", PORT_MSICFG, PORT_RID2SID, PORT_RID2SID_VALID);
    printf("phy,%llu\n", (unsigned long long)(UINT64_C(0x680000000) + CORE_PHY_DEFAULT_BASE(0)));
    printf("timing,%llu,%llu,%llu,%llu,%llu,%llu\n",
        (unsigned long long)SOURCE_ACK_US * 1000,
        (unsigned long long)SOURCE_READY_US * 1000,
        (unsigned long long)SOURCE_LINK_MS * 1000000,
        (unsigned long long)SOURCE_POLL_US * 1000,
        (unsigned long long)SOURCE_HOLD_MS * 1000000,
        (unsigned long long)SOURCE_CONFIG_MS * 1000000);
    return 0;
}
