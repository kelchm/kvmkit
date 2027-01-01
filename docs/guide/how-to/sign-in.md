# Sign in to the web console

Open the appliance’s HTTPS address. If you see **Password required**, run `kvmkitctl auth set-password` as root on the appliance, then reload the page.

1. Leave **Username** set to `admin`. It identifies the appliance’s single administrator and is read-only.
2. Enter the appliance password or fill it from your password manager.
3. If **6-digit code** appears, enter the current code from your authenticator.
4. Select **Sign in** or press Enter.

If the console asks for a code after you submit the password, enter the code and select **Sign in** again. If you see **Invalid credentials**, re-enter the password and use a fresh code if required.

## Save a login

Use the appliance’s HTTPS address and the username `admin` for the saved login. If you already have a password-only entry, edit that entry to add the username. Keep a separate entry for each appliance.

To sign out, open the appliance name and select **Sign out**.
