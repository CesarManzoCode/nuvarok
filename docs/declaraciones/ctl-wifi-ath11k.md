---
id: ctl-wifi-ath11k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath11k
depende_de: [controlador, biblioteca, comun-qualcomm-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-379]
zonas_protegidas: []
---

# ctl-wifi-ath11k

## Qué hace y qué promete
Las Wi-Fi 6 y 6E de ath11k por PCIe: QCA6390, WCN6855 (hw2.0 y 2.1, con sus
variantes QCA2066 y QCA6698AQ) y QCN9074. Sube el firmware por MHI con el dato
de placa que elige el subsistema, busca en las tres bandas, asocia estaciones,
ofrece un punto de acceso (también en canales con radar, que el firmware
vigila), pone claves, agrega, ahorra energía, sigue la región, suspende y vuelve
a arrancar el firmware si se cae. El QCN9074 sirve además de monitor, con
anillos propios; en los demás Linux tampoco lo ofrece y se contesta que no está
soportado.

## Se toca libremente
Capacidades declaradas, plazos y profundidad de anillos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `chip.rs` son datos de cada chip: registros, anillos y la forma del
  descriptor de recepción, que cambia entre generaciones. Un desplazamiento mal
  puesto da tramas que parecen dañadas.
- Los descriptores de enlace de MSDU vuelven al chip: quien lee uno de un anillo
  de errores tiene que devolverlo.
- Un solo MSI: todos los anillos se miran en cada aviso.

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- En el monitor las tramas llegan sin señal ni tasa (no se pone el anillo de
  estado) y no se inyectan tramas.
- Fuera del monitor, una trama que ocupe más de un búfer de 2048 bytes se
  descarta.
- Sin señal por trama.
- Sin registros sombra, sin ahorro del enlace PCIe (ASPM queda apagado) y sin
  la calibración en frío.
- El nombre de variante de la placa que da el BIOS (SMBIOS) no se usa.
- Sin formación de haces, TWT ni umbrales PPE; sin UAPSD en el punto de acceso;
  las respuestas de sonda no se delegan.
- No se espera la confirmación de clave puesta ni la de par asociado.
- En 6 GHz no se distinguen las clases de potencia.
- Se usa solo la primera radio de un chip con varias.
- Lo que falta de [la común](comun-qualcomm-wifi.md).
