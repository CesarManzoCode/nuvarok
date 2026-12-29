---
id: ctl-plataforma-rgb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/rgb
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: [E-435]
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
| MSI de las placas nuevas (informes 0x50 y 0x51) | JARGB 1 a 3, JAF, J_PIPE 1 y 3, JRGB 1 | apagado y fijo |
| Accesorios Razer sin teclas y ratones Corsair | una | apagado y fijo |
| Teclados Corsair (K65, K68, K70, K70 MK.2, K95, K95 Platinum, Strafe) | cada tecla | apagado y fijo |
| Corsair K55 | izquierda, centro y derecha | apagado y fijo |

No guarda nada en la memoria del aparato; repone al despertar lo que el usuario puso.
Las luces de Logitech y de los teclados y ratones Razer no van aquí: las pone el módulo de
entrada que ya tiene su interfaz ([entrada](entrada.md)).

En las tiras Aura, apagado y fijo van en modo directo, LED por LED (120). En las MSI nuevas se lee
la configuración de la placa y solo se cambian las filas de los conectores que se ponen.

## Se toca libremente
Textos y la lista de identificadores que comparten protocolo.

## No tocar sin revisar
Que no tome interfaces de teclas ni de puntero.

## Dónde tener más cuidado
Los informes de salida van por el punto de salida de la interfaz si lo hay; los demás, por la
tubería de control. La interfaz 1 de los ratones Logitech lleva también las teclas de macro: no se
toma.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Corsair: las teclas salen por su número, sin nombre ni posición; alfombrillas y memorias. El
  K95 Platinum SE usa la tabla del K95 Platinum sin haberlo confirmado.
- Aura: el color por LED suelto de una tira, el color de una zona de efectos más allá del LED 16 y
  los firmware AULA3-AR32 (numeran distinto los canales).
- ENE en los SMBus donde no se escribe nada (FCH de AMD, Hygon y ATI, AMD 8111): no se buscan ni
  se manejan ([E-435](../errores/E-435.md)).
- ENE de memoria: recolocarlas desde la dirección común (0x77) a una libre.
- Gigabyte: efectos animados y tiras direccionables por LED.
- MSI: en las placas nuevas, J_PIPE y JRGB solo se ofrecen en los modelos conocidos (el nombre
  de placa de SMBIOS) y el color es el mismo para todo el conector; en las demás, velocidad
  elegible.
