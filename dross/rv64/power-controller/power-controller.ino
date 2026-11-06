// Uno D7 -> ULN2003 IN1. HIGH sinks relay-coil current; LOW releases it.
// Every press ends locally after 300 ms, even if the USB host disconnects.
#include <Arduino.h>

constexpr uint8_t CONTROL_PIN = 7;
constexpr uint32_t PRESS_MS = 300;
bool pressed = false;
uint32_t started = 0;
char line[24];
uint8_t used = 0;
bool overflow = false;

void release() {
  digitalWrite(CONTROL_PIN, LOW);
  pressed = false;
}

void command() {
  line[used] = '\0';
  if (overflow) {
    Serial.println(F("ERR LENGTH"));
  } else if (!strcmp(line, "PING")) {
    Serial.println(F("DROSS-POWER 1"));
  } else if (!strcmp(line, "STATUS")) {
    Serial.println(pressed ? F("PRESSED") : F("RELEASED"));
  } else if (!strcmp(line, "RELEASE")) {
    release();
    Serial.println(F("OK RELEASED"));
  } else if (!strcmp(line, "PRESS")) {
    if (pressed) {
      Serial.println(F("ERR BUSY"));
    } else {
      started = millis();
      pressed = true;
      digitalWrite(CONTROL_PIN, HIGH);
      Serial.println(F("OK PRESS"));
    }
  } else {
    Serial.println(F("ERR COMMAND"));
  }
  used = 0;
  overflow = false;
}

void setup() {
  digitalWrite(CONTROL_PIN, LOW);
  pinMode(CONTROL_PIN, OUTPUT);
  Serial.begin(115200);
  Serial.println(F("READY"));
}

void loop() {
  if (pressed && uint32_t(millis() - started) >= PRESS_MS) {
    release();
    Serial.println(F("OK RELEASED"));
  }
  // One byte per loop keeps the local release deadline ahead of input floods.
  if (Serial.available()) {
    const char c = Serial.read();
    if (c == '\n') command();
    else if (c != '\r') {
      if (used < sizeof(line) - 1) line[used++] = c;
      else overflow = true;
    }
  }
}
