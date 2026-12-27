---
id: ctl-plataforma-rgb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/rgb
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-rgb

Luces de colores. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
| Aparato | Zonas | Efectos |
|---|---|---|
| ASUS Aura USB | cada LED de la placa y cada tira | los seis, el modo es de todo el canal |
| ENE (Aura por SMBus) | por LED, hasta 10 | los seis, el modo es de todo el chip |
| Gigabyte RGB Fusion 2 | 8 | apagado y fijo |
| MSI Mystic Light (informes de 112, 162 y 185 bytes) | las de la placa | apagado, fijo, respiración, parpadeo |
| MSI de las placas nuevas (informes 0x50 y 0x51) | JARGB 1 a 3 y JAF | apagado y fijo |
| Accesorios Razer, ratones Corsair, teclados Corsair (K65, K70, K95 y Strafe clásicos) | una | apagado y fijo |
| Ratones Logitech con HID++ 2.0 (0x8070 u 0x8071) | las que declaren | apagado y fijo |

No guarda nada en la memoria del aparato; repone al despertar lo que el usuario puso.

## Se toca libremente
Textos y la lista de identificadores que comparten protocolo.

## No tocar sin revisar
Que no tome interfaces de teclas ni de puntero.

## Dónde tener más cuidado
Los informes de salida van por el punto de salida de la interfaz si lo hay; los demás, por la
tubería de control. La interfaz 1 de los ratones Logitech también lleva las teclas de macro: al
tomarla para las luces dejan de llegar.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Razer teclados y ratones: sus órdenes van por la interfaz 0, que es la de las teclas o el
  puntero; hace falta poder mandar informes a una interfaz que otro módulo tiene.
- Teclados Logitech: su interfaz de HID++ lleva además las teclas de multimedia; mismo dato.
- Corsair: color por tecla (faltan las tablas de teclas), K55, K68, K70 MK.2 y K95 Platinum
  (piden una preparación más), alfombrillas y memorias.
- Aura: tiras direccionables por LED (modo directo), el color de las tiras más allá del LED 16 y
  los firmware AULA3-AR32 (numeran distinto los canales).
- ENE de memoria: recolocarlas desde la dirección común (0x77) a una libre.
- Gigabyte: efectos animados y tiras direccionables por LED.
- MSI: en las placas nuevas, los conectores J_PIPE y JRGB (dependen del modelo de placa, que no
  se sabe desde el módulo) y color por LED; en las demás, velocidad elegible.
