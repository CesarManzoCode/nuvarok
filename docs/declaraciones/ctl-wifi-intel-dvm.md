---
id: ctl-wifi-intel-dvm
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/intel-dvm
depende_de: [controlador, biblioteca, intel-wifi, wifi]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-314, E-375]
zonas_protegidas: []
---

# ctl-wifi-intel-dvm

## Qué hace y qué promete
Los wifi Intel anteriores a la serie 7000: 5100, 5300, 5150, 5350, 1000, 100,
6200, 6300, 6205, 1030, 6230, 6235, 130, 6250, 6150, 2200, 2230, 105 y 135. Son
802.11n y su firmware se llama DVM.

Lee la memoria de fábrica (EEPROM u OTP), calibra la radio con el firmware de
arranque y carga el de trabajo. Busca, conecta, pasa datos con agregación, cifra
CCMP en el chip, ahorra entre balizas y hace de monitor. Con firmware y tarjeta
de dos redes hace de punto de acceso (hasta 12 clientes) junto a la conexión, en
el mismo canal. Ajusta en marcha la sensibilidad y la ganancia de cada antena, y
elige las tasas por software. En los que llevan Bluetooth reparte con él el aire
de 2.4 GHz.

Se frena y se apaga por calor, se recupera de una caída del firmware mostrando su
tabla de error y sus últimos sucesos, y al suspender y reanudar hace lo mismo que
`ctl-wifi-intel`.

## Se toca libremente
Capacidades declaradas, plazos, textos, y las balizas perdidas con que se da por
perdido al punto (16, elegido aquí).

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `redes.rs`: `RXON` sin asociar borra estaciones y claves del firmware. Todo
  cambio de una red pasa por `comprometer`, que las repone.
- Una búsqueda ocupa la radio: potencia, ahorro y antenas que cambien mientras
  tanto se mandan al terminar (`recoger_busqueda`).
- La cola de órdenes es la 4, o la 9 si hay segunda red: se decide antes de
  cargar el firmware.
- En un canal de solo escuchar el firmware no transmite hasta oír al punto; la
  red queda `callada` y sus colas esperan.
- El termómetro del 5150 usa otra unidad (`desvio`).

## Pruebas
Sin pruebas en hardware ni compilación.

## Lo que falta
- TKIP, WEP y BIP los cifra el servicio, aunque el chip sabe TKIP y WEP.
- U-APSD y radar como punto de acceso.
- Cambio de canal anunciado por el punto: la cuenta la lleva el servicio, que
  después pide el contexto nuevo; la orden propia del firmware (0x72) no se usa.
- Quedarse en un canal ajeno, y partir tramas: contesta que no está soportado.
- Monitor de tramas con FCS malo: el firmware no las entrega con el filtro usado.
- Con el Bluetooth ocupando una antena no se le pide al punto que envíe por un
  solo flujo (SM PS).
- Con conexión y punto propio a la vez el aire se parte por mitades fijas.
- La parte de WiMAX de los 5150, 5350, 6150 y 6250 no se usa.
- Despertar al equipo por la red (WoWLAN).
- Límites de potencia del fabricante del equipo y STBC en las tasas.
- Tras el corte por calor se vuelve a cargar a los 5 s sin medir antes la
  temperatura; si sigue caliente, se corta otra vez.
