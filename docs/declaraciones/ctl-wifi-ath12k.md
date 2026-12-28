---
id: ctl-wifi-ath12k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath12k
depende_de: [controlador, biblioteca, comun-qualcomm-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-379]
zonas_protegidas: []
---

# ctl-wifi-ath12k

## Qué hace y qué promete
Las Wi-Fi 7 de ath12k por PCIe: WCN7850 hw2.0 y QCN9274 hw2.0. Sube el firmware
por MHI, busca en las tres bandas, asocia estaciones hasta en 802.11be (EHT,
con 320 MHz en 6 GHz y trozos perforados), ofrece un punto de acceso (también en
canales con radar, que el firmware vigila), pone claves, agrega, ahorra energía,
sigue la región, sirve de monitor, suspende y vuelve a arrancar el firmware si
se cae.

El WCN7850 además se une a un punto por dos enlaces a la vez (MLO): un vdev y un
par por enlace, con las colas de reordenamiento compartidas; el firmware reparte
los datos. No usa EMLSR.

## Se toca libremente
Capacidades declaradas, plazos y profundidad de anillos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `chip.rs`: el descriptor de recepción del WCN7850 y el del QCN9274 no tienen
  la misma forma.
- El chip traduce la dirección de cada búfer por un identificador que se le
  programa al arrancar (conversión por hardware).
- Los descriptores de enlace de MSDU vuelven al chip tras leerlos.
- El monitor no es igual en los dos: el WCN7850 pide al MAC todo lo que oye y lo
  recibe por el anillo de errores; el QCN9274 tiene dos anillos propios y el
  estado en TLV (`monitor.rs`).

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- MLO: solo como estación y solo en el WCN7850 (dos enlaces). El QCN9274
  necesita además armar el grupo de chips y no lo anuncia; no hay punto de
  acceso de varios enlaces ni EMLSR, ni se cambian los enlaces activos después
  de asociar.
- En el monitor las tramas llegan sin señal ni tasa (están en los TLV de estado,
  que no se leen), no se inyectan tramas, y en el WCN7850 las propias de otra
  interfaz siguen su camino normal. En el QCN9274 con «native wifi» el campo de
  QoS se repone en cero.
- QCN9274 hw1.0 y QCC2072: se rechazan por su nombre.
- Fuera del monitor, una trama que ocupe más de un búfer de 2048 bytes se
  descarta.
- Sin señal por trama, sin registros sombra, sin ahorro del enlace PCIe y sin la
  calibración en frío.
- Un solo anillo de envío.
- El punto de acceso al que se une se busca por su dirección.
- Sin formación de haces ni TWT; los umbrales PPE de EHT no se copian (se pide
  el relleno de 16 µs); las respuestas de sonda no se delegan.
- No se espera la confirmación de clave puesta ni la de par asociado.
- Lo que falta de [la común](comun-qualcomm-wifi.md).
