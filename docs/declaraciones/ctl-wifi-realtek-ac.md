---
id: ctl-wifi-realtek-ac
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-ac
depende_de: [biblioteca, controlador, realtek-wifi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-wifi-realtek-ac

Módulo de la familia `wifi` para los Realtek 802.11ac; lo común está en
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md).

## Qué hace y qué promete
RTL8822B, RTL8822C, RTL8821C, RTL8723D, RTL8703B, RTL8814A (por PCIe, USB o SDIO según
donde exista cada uno) y RTL8812A y RTL8821A/8811A (solo USB): encendido, firmware
(`rtw88/`), memoria de fábrica, tablas de banda base y radio, canales y anchos, límites
de potencia, envío por colas con agregación y tasas elegidas por el firmware, recepción,
claves en el chip, estación y punto de acceso, monitor, ahorro LPS, reinicio ante un
firmware colgado, suspender, reanudar y desconexión. El 8814A usa tres flujos
espaciales si su placa los cablea y va por PCIe o USB de 5 Gb/s, y dos si no.

Calibraciones: la I/Q la hace el firmware en 8822B, 8822C y 8821C y el controlador en
los demás (8723D, 8703B, 8812A, 8821A y 8814A), con el núcleo común de
[realtek-wifi](realtek-wifi.md) en los 8723; la continua de los convertidores del 8822C,
la ganancia de transmisión (GAPK) y la predistorsión (DPK) del 8822C, el controlador.
La de continua se guarda y al volver a encender la radio se repone en vez de repetirla.
GAPK y DPK son solo del 8822C: los demás no los llevan.

Cada segundo, con un canal puesto: compensación de la potencia por temperatura en los
ocho chips (y recalibración si el termómetro se mueve 8 grados), ganancia inicial según
las falsas alarmas y la señal, umbral de detección de CCK, umbral de canal ocupado según
la norma del país (8822B y 8822C), tasas de respuesta y máscara de tasas según la señal
de cada estación y, en el 8822C, la cadena por la que sale un solo flujo. Al recorrer
canales la ganancia inicial se pone en la de mayor alcance. Conectado como estación, en
8812A, 8821A, 8814A y 8822C el cristal se corre hacia la frecuencia del punto según lo
que se desvían sus tramas (en el 8822C no con el Bluetooth encendido), y el 8812A que
oye menos de la mitad de las balizas abre la recepción del todo.

Formación de haces, del lado que la recibe: con un punto que la ofrezca, el chip contesta
sus sondeos; un usuario a la vez en 8812A, 8821A, 8814A, 8822B, 8822C y 8821C, y además
varios a la vez en los tres últimos, con la tabla de grupos que manda el punto.

Energía: conectado, ahorro LPS; encendida pero sin ningún canal puesto (sin conexión ni
búsqueda, red propia o monitor) durante 3 segundos, el chip se apaga entero y vuelve a
encenderse solo, con la interfaz, el filtro y las antenas como estaban, en cuanto algo lo
necesite. El servicio puede poner un tope en dBm a la potencia de todas las tasas. Con el
firmware del 8822C la búsqueda la hace el chip: recorre los canales, sondea y vuelve al de
la conexión entre uno y otro, con los datos retenidos mientras está fuera. Por PCIe se mira el interruptor de radio del equipo (`W_DISABLE#`, GPIO 9) y se
avisa al servicio cuando cambia; por USB y SDIO no hay interruptor.

Convivencia con Bluetooth en las placas que lo declaran (8822B, 8822C, 8821C, 8723D,
8703B y 8821A): con los mensajes del firmware sobre el Bluetooth, el tablón de avisos y
los contadores del árbitro se sabe si está, si busca, se está enlazando y qué usa (voz,
entrada, audio, red); con lo que hace el wifi (ocupado, buscando, conectando, ahorro,
banda, señal) se elige el reparto de la antena y el ritmo TDMA, se le dice al Bluetooth
el canal del wifi, se acortan los reintentos y, mientras un ritmo lo exija, no se duerme.
Para el 8812A el fabricante no trae tablas: en las placas que declaran Bluetooth solo se
dan las prioridades a sus respuestas y balizas.

## Dónde tener más cuidado
El orden del encendido y de la carga del firmware, y las tablas por condición: con una
placa mal leída se cargan ganancias de otra.

### Lo que falta
- Elegir las antenas a mano fuera de 8822B y 8822C.
- La búsqueda por el chip pregunta por dos nombres como mucho (el de cualquiera y una red
  oculta): las demás redes ocultas guardadas no se sondean en esa búsqueda. No se hace
  siendo punto de acceso.
- La formación de haces del lado que emite (siendo punto de acceso), que rtw88 tampoco
  hace.
- De la convivencia con Bluetooth: el ritmo especial para mandos de juego (identificarlos),
  el modo sin reparto y la potencia recortada de las placas con dos antenas, el nivel de
  ruido en CCK al elegir tabla y el alargue del turno del wifi cuando el acuse cae a CCK.
- El interruptor de radio se lee como en los Realtek PCIe anteriores y posteriores a
  estos; en estos chips no está comprobado con hardware.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
