---
id: ctl-plataforma-asus
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/asus
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-asus

## Qué hace y qué promete
Portátiles ASUS, ROG y TUF por su bloque WMI: teclas, modo tableta, luz del teclado, luces TUF y barra, luz de silencio del micrófono, temperatura, giro, perfiles, límite de carga y los interruptores (sobremarcha del panel, cámara, conmutador de gráfica, apagado de la gráfica, eGPU y bloqueo de Fn). Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Cada función se ofrece solo con su bit de presencia; DEVS escribe en el firmware. Las combinaciones de gráfica que dejan sin pantalla se niegan; el conmutador de gráfica vale tras reiniciar.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Límites de potencia de «armoury»: no se ofrecen.
- Ventilador en manual y curvas: no se ofrecen.
