---
id: ctl-wifi-mt7915
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/mt7915
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-mt7915

## Qué hace y qué promete
MediaTek MT7915 y MT7916 (MT7906), MT7615, MT7663 y MT7611, y MT7996, MT7992
y MT7990, por PCIe.

En los MT7915 y MT7916: firmware, calibración de la memoria
de fábrica o de referencia, una o dos radios (una banda a la vez en uso),
2,4 y 5 GHz hasta 80 MHz con HT y VHT, estación, punto de acceso y monitor,
claves TKIP, CCMP y GCMP, agregación, búsqueda, reinicio tras caída, suspender
y reanudar, desconexión.

En los MT7615, MT7663 y MT7611 (`connac1/`): firmware, calibración de la
memoria de fábrica, una radio, 2,4 y 5 GHz hasta 80 MHz con HT y VHT,
estación, punto de acceso con baliza en el firmware y monitor, claves TKIP,
CCMP y GCMP escritas en la tabla, agregación, búsqueda, reinicio tras caída,
suspender y reanudar, desconexión. El chip no elige tasas: las elige el
servicio y cada envío devuelve su estado.

En los MT7996, MT7992 y MT7990 (`connac3/`): firmware según la placa,
calibración de la memoria de fábrica, de la EEPROM o de referencia según sus
amplificadores, con las correcciones de cada integrado de radio; dos o tres
radios (2,4, 5 y 6 GHz, una en uso a la vez) hasta 160 MHz con HT, VHT y HE,
estación, punto de acceso con baliza en el firmware y monitor, claves TKIP,
CCMP y GCMP, agregación, búsqueda, protección térmica, reinicio tras caída,
suspender y reanudar, desconexión. Las tasas las elige el firmware.

## Se toca libremente
Identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `tarjeta.rs`: ventanas de registros y formato del descriptor de envío.
- `ordenes.rs`: cuerpos que interpreta el firmware; el orden de los registros de
  una estación importa.
- `connac1/`: en el MT7615 la fila de la tabla y el registro de la estación son
  dos órdenes; en el MT7663 van juntos. Volver a poner una fila borra sus claves.
- `connac3/`: las órdenes van al procesador de la radio, al de datos o a los dos
  según cuál sea; desde que arranca el de datos, todas entran por su cola. El
  MT7990 no lo tiene. Las calibraciones dependen de la placa, no solo del chip.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- En los MT7915 y MT7916: 802.11ax, 160 MHz y 6 GHz.
- Varias radios a la vez: se anuncia un solo canal.
- La segunda función PCIe del MT7916, el MT7996 y el MT7992 no se usa: contesta
  que la maneja la primera.
- En connac3: multienlace, 802.11be y 320 MHz (funciona como Wi-Fi 6E);
  reordenado y reparto por hardware (RRO, WED); formación de haces, MU y OFDMA;
  A-MSDU al enviar; reparto de aire entre estaciones; color de BSS; la
  protección HT y ERP que pida la red; límites de potencia por canal y región
  (se usa la calibrada); detección de radar; ahorro de energía (se rechaza);
  WEP, BIP y protección de balizas en el chip.
- El MT7992 2x4: sus archivos de firmware no están en linux-firmware; contesta
  cuáles faltan.
- MT7663 por USB y SDIO: sin reglas.
- En connac1: segunda banda a la vez y 160 MHz; solo se usa la primera tasa de
  cada envío (sin caída a otras); LDPC al enviar; detección de radar; límites de
  potencia por tasa (se aplica el tope de la región); ahorro de energía (se
  rechaza); WEP y BIP en el chip; equipos con la memoria de fábrica vacía (se
  rechazan).
- En los MT7915 y MT7916: detección de radar, tablas de potencia, protección
  térmica, datos de calibración previa, WEP, BIP en el chip, ahorro de energía.
