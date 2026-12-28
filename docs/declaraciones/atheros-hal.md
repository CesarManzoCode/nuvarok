---
id: atheros-hal
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/atheros-hal
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# atheros-hal

## Qué hace y qué promete
Lo que comparten los módulos Wi-Fi de Atheros. Común a todos: acceso a registros
con plazos, regulatorio (dominios, CTL), canales, tasas, tramas, baliza, caché
de claves y detector de radares. En `ath9/`, el chip de AR5416 a QCA9565 (PCI,
PCIe y los USB con firmware): reinicio, EEPROM y OTP de las cuatro formas,
tablas iniciales por revisión, potencia, calibración (ruido, IQ de recepción y
de envío, ganancia y continua, detector de pico), frecuencias espurias, ANI,
colas, descriptores, interrupciones, GPIO, sueño del chip y diversidad de LNA.

No conoce el bus: cada módulo le da cómo leer y escribir registros.

## Se toca libremente
Textos, plazos de espera y notas del diario.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `tablas/`, `ath9/regs.rs`, `ath9/eeprom/mapa.rs` y las plantillas de AR9300
  salen de los programas `extraer-*.py`: se corrigen en ellos.
- El orden del reinicio (`ath9/chip.rs`) es el que el chip necesita; la EEPROM y
  las tablas se escriben antes de calibrar.
- El ruido de fondo que se lee se acota antes de usarlo: un valor absurdo deja
  sordo al receptor.

## Pruebas
Ninguna automática y nada probado en hardware. Con qué se cotejó:
[I-096](../investigacion/externa/I-096.md).

### Lo que falta
- **PAPRD** (predistorsión del amplificador de AR9003): no se entrena; se envía
  con las potencias de la EEPROM. El manejo de referencia también la trae
  apagada y el catálogo no tiene un ajuste por aparato para encenderla.
- **Convivencia con Bluetooth** (tres cables y MCI): no se arranca. Es lo que el
  manejo de referencia hace por omisión (`btcoex_enable=0`); con las dos radios
  usando a la vez la misma antena el caudal puede bajar.
- Diversidad de antena repartida con Bluetooth: no, por lo mismo.
- Calibración RTT (AR9462) y cambio de canal sin reinicio completo: cada cambio
  de canal reinicia el chip.
- AR9100 y las variantes dentro de un SoC; canales de 5 y 10 MHz.
- TWT, encuesta de ocupación del canal y 802.11ac.
