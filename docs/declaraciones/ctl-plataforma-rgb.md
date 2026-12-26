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
| ASUS Aura USB | por canal | los seis |
| ENE (Aura por SMBus) | por LED, hasta 10 | los seis, el modo es de todo el chip |
| Gigabyte RGB Fusion 2 | 8 | apagado y fijo |
| MSI Mystic Light (informes de 112, 162 y 185 bytes) | las de la placa | apagado, fijo, respiración, parpadeo |
| Accesorios Razer, ratones Corsair, Logitech G203 | una | apagado y fijo |

No guarda nada en la memoria del aparato; repone al despertar lo que el usuario puso.

## Se toca libremente
Textos y la lista de identificadores que comparten protocolo.

## No tocar sin revisar
Que no tome interfaces de teclas ni de puntero.

## Dónde tener más cuidado
Los informes se mandan por la tubería de control; un aparato que solo atienda su punto de salida no hará caso.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- El servicio no da aparatos USB a la familia ni publica `ene-rgb` en el SMBus: hoy no llega ningún aparato.
- Aura: direccionables solo cambian de efecto y el primer color; el modo directo por LED, los colores más allá del LED 16 y los firmware AULA3-AR32 (numeran distinto los canales).
- ENE de memoria: recolocarlas desde la dirección común (0x77) a una libre.
- Gigabyte: efectos animados (respiración, parpadeo, ciclo, onda) y tiras direccionables por LED.
- MSI: placas de informe de 761 bytes, color por LED y velocidad elegible.
- Razer: teclados y ratones; Corsair: teclados, alfombrillas y memorias; Logitech: lo que no sea el G203 (HID++ por función).
