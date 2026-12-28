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
MediaTek MT7915 y MT7916 (MT7906), MT7615 y MT7611, y MT7996, MT7992 y MT7990,
por PCIe; MT7663 por PCIe, USB y SDIO.

En los MT7915 y MT7916: firmware, calibración de la memoria de fábrica o de
referencia, una o dos radios (una banda a la vez en uso), 2,4 y 5 GHz (y 6 en
el 7916) hasta 160 MHz con HT, VHT y HE, estación, punto de acceso y monitor,
claves TKIP, CCMP y GCMP, agregación, búsqueda, protección térmica.

En los MT7615, MT7663 y MT7611 (`connac1/`): firmware, calibración de la
memoria de fábrica, una radio, 2,4 y 5 GHz hasta 80 MHz con HT y VHT,
estación, punto de acceso con baliza en el firmware y monitor, claves WEP, TKIP,
CCMP y GCMP escritas en la tabla, agregación con bajada a tasas de respaldo,
búsqueda. El chip no elige tasas: las elige el servicio y cada envío devuelve su
estado.

En los MT7996, MT7992 y MT7990 (`connac3/`): firmware según la placa,
calibración de la memoria de fábrica, de la EEPROM o de referencia según sus
amplificadores, con las correcciones de cada integrado de radio; dos o tres
radios (2,4, 5 y 6 GHz, una en uso a la vez) con HT, VHT, HE y EHT, hasta
160 MHz y 320 en 6 GHz; estación (también por varios enlaces), punto de acceso
con baliza en el firmware y monitor, claves TKIP, CCMP y GCMP, agregación,
búsqueda, protección térmica. Las tasas las elige el firmware.

En todos: ninguna trama sale por encima del tope del país en ningún canal ni
ancho; detección de radar (menos el MT7663, que no la tiene) para ofrecer red
propia en canales que la piden; reinicio tras caída, suspender y reanudar,
desconexión. El ahorro de energía de estación lo marca el servicio; el chip no
se duerme.

## Se toca libremente
Identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `tarjeta.rs`: ventanas de registros y formato del descriptor de envío.
- `ordenes.rs`: cuerpos que interpreta el firmware; el orden de los registros de
  una estación importa.
- `radar.rs`: los umbrales son datos regulatorios; no se ajustan sin fuente.
- `connac1/`: en el MT7615 la fila de la tabla y el registro de la estación son
  dos órdenes; en el MT7663 van juntos. Volver a poner una fila borra sus claves.
- `connac3/`: las órdenes van al procesador de la radio, al de datos o a los dos
  según cuál sea; desde que arranca el de datos, todas entran por su cola. El
  MT7990 no lo tiene. Las calibraciones dependen de la placa, no solo del chip.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- Varias radios a la vez: se anuncia un solo canal.
- La segunda función PCIe del MT7916, el MT7996 y el MT7992 no se usa: contesta
  que la maneja la primera.
- En connac3: en la conexión de varios enlaces se envía solo por el primero y no
  hay EMLSR; reordenado y reparto por hardware (RRO, WED); formación de haces,
  MU y OFDMA; armado de A-MSDU desde Ethernet en el chip (los junta el
  servicio); reparto de aire entre estaciones; color de BSS; la protección HT y
  ERP que pida la red.
- WEP en el chip en MT7915/7916 y connac3: el controlador de referencia no la
  pone en estos chips; la cifra el servicio.
- Claves de integridad (BIP) y protección de balizas en el chip: el servicio
  firma y comprueba siempre él; para usarlas haría falta que no lo hiciera
  cuando el chip la toma.
- Potencias por tasa calibradas de cada canal: se usa la de fábrica acotada por
  el tope del país.
- El MT7992 2x4: sus archivos de firmware no están en linux-firmware; contesta
  cuáles faltan.
- En connac1: segunda banda a la vez y 160 MHz; LDPC al enviar; equipos con la
  memoria de fábrica vacía (se rechazan). El MT7663 por USB y SDIO no se ha
  probado.
- En los MT7915 y MT7916: datos de calibración previa.
- La detección de radar no se ha probado contra un generador de pulsos: ofrecer
  red en esos canales no está certificado.
