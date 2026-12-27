---
id: ctl-wifi-carl9170
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/carl9170
depende_de: [atheros-hal, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-carl9170

## Qué hace y qué promete
Los adaptadores USB con AR9170 (802.11n, 2,4 y 5 GHz). Sube `carl9170-1.fw`,
programa MAC, banda base y radio, y lee la EEPROM. Estación, punto de acceso y
monitor; agregación al enviar; claves; reinicio ante cuelgue; sueño de la radio
entre balizas si el firmware lo sabe hacer; suspender (vuelve a subir el
firmware), reanudar y desenchufe.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La radio solo se duerme después de que el punto acusó el aviso de ahorro y se
  despierta con cualquier envío, baliza con tráfico o cambio de canal.
- `src/tablas.rs` sale de `extraer-tablas.py`.
- El punto de acceso depende de que el firmware guarde las tramas de grupo hasta
  la baliza; sin eso se contesta que no está soportado.

## Pruebas
Ninguna automática y nada probado en hardware.

### Lo que falta
- La potencia por banda (CTL) se aplica con los límites de FCC.
- Las claves de grupo del punto de acceso y las de una segunda interfaz las
  cifra el equipo, no el chip.
- El aviso de radar del firmware solo se anota: no se deja el canal.
- Fragmentar al enviar, apagar antenas de recepción, varios enlaces y seguir
  solo un cambio de canal: contesta que no están soportados.
