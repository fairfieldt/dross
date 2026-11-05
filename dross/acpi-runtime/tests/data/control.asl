// Compile with: target/deck-acpi/iasl -p acpi-runtime/tests/data/control acpi-runtime/tests/data/control.asl
DefinitionBlock ("", "DSDT", 2, "DROSS", "CTRLTEST", 1)
{
    OperationRegion (TREG, SystemIO, 0x500, 1)
    Field (TREG, ByteAcc, NoLock, Preserve) { TF00, 8 }
    Name (_S0, Package (4) { 0, 0, 0, 0 })
    Name (_S3, Package (4) { 3, 3, 0, 0 })
    Name (FAIL, 0)
    Name (PCNT, 0)
    Name (PVAL, 0)
    Name (WCNT, 0)
    Name (WVAL, 0)
    Name (SCNT, 0)
    Name (SVAL, 0)
    Method (FAI1) { Store (1, FAIL) }
    Method (FAI2) { Store (2, FAIL) }
    Method (FAI3) { Store (3, FAIL) }
    Method (FAI4) { Store (4, FAIL) }
    Method (CLRF) { Store (0, FAIL) }
    Method (_PTS, 1) {
        Increment (PCNT)
        Store (Arg0, PVAL)
        If (LEqual (FAIL, 1)) { Divide (1, Subtract (FAIL, 1), Local0, Local1) }
        If (LEqual (FAIL, 4)) { Sleep (2000) Sleep (2000) Sleep (2000) }
    }
    Method (_WAK, 1) {
        Increment (WCNT)
        Store (Arg0, WVAL)
        If (LEqual (FAIL, 2)) { Divide (1, Subtract (FAIL, 2), Local0, Local1) }
        Return (Package (2) { 0, 0 })
    }
    Scope (_SI) {
        Method (_SST, 1) {
            Increment (\SCNT)
            Store (Arg0, \SVAL)
            If (LEqual (\FAIL, 3)) { Divide (1, Subtract (\FAIL, 3), Local0, Local1) }
        }
    }
    Scope (_GPE) {
        Method (_L01, 0) {}
        Method (_L02, 0) {}
    }
    Device (PWRB) { Name (_HID, "PNP0C0C") }
    Device (BATT) { Name (_HID, "PNP0C0A") }
    Method (PRSS) { Notify (PWRB, 0x80) }
    Method (WAKE) { Notify (PWRB, 0x02) }
    Method (BATS) { Notify (BATT, 0x80) }
}
